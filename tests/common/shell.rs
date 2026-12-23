//! Runs shell commands as an agent does, with and without the shims.
#![allow(dead_code, reason = "no test file uses all of it")]

use std::ffi::OsString;
use std::fs;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::common::{ard, directory, isolate, text};

/// How the shims are activated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    /// `ard exec -- <shell> -c <script>`
    Exec,
    /// `eval "$(ard env <dir>)"` before the agent starts, then `bash -c`
    BashEnv,
}

/// Where the agent collects output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capture {
    /// One pipe for output and errors.
    Merged,
    TwoPipes,
    File,
    #[cfg(unix)]
    Socket,
    #[cfg(unix)]
    Terminal,
}

pub const CAPTURES: &[Capture] = &[
    Capture::Merged,
    Capture::TwoPipes,
    Capture::File,
    #[cfg(unix)]
    Capture::Socket,
    #[cfg(unix)]
    Capture::Terminal,
];

#[derive(Debug, PartialEq, Eq)]
pub struct Captured {
    pub stdout: String,
    pub stderr: String,
    pub code: Option<i32>,
}

#[derive(Debug, Clone)]
pub struct Shell {
    pub program: PathBuf,
    pub options: &'static str,
}

impl Shell {
    pub fn is_bash(&self) -> bool {
        let name = self.program.file_stem().unwrap();
        name == "bash"
    }
}

fn find(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let mut found = std::env::split_paths(&path).map(|dir| dir.join(name));
    found.find(|path| path.is_file())
}

/// Every shell and way of calling it that has to work on this platform.
#[cfg(unix)]
pub fn shells() -> Vec<Shell> {
    let mut shells = Vec::new();
    for name in ["bash", "sh", "zsh"] {
        let Some(program) = find(name) else {
            // Developers may lack zsh. CI must not skip it silently.
            assert!(std::env::var_os("CI").is_none(), "{name} is missing");
            continue;
        };
        for options in ["-c", "-lc"] {
            let program = program.clone();
            shells.push(Shell { program, options });
        }
    }
    shells
}

/// Git Bash, by the wrapper that puts its own directories first on `PATH`, and
/// directly. `bash` on `PATH` may be that of WSL.
#[cfg(windows)]
pub fn shells() -> Vec<Shell> {
    let git = PathBuf::from(std::env::var_os("ProgramFiles").unwrap()).join("Git");
    let shell = |path: &str, options| Shell {
        program: git.join(path),
        options,
    };
    vec![
        shell(r"bin\bash.exe", "-c"),
        shell(r"bin\bash.exe", "-lc"),
        shell(r"usr\bin\bash.exe", "-c"),
    ]
}

pub fn bash() -> Shell {
    shells().into_iter().find(Shell::is_bash).unwrap()
}

/// A directory to work in, with shims beside it.
pub struct Sandbox {
    pub root: PathBuf,
    pub shims: PathBuf,
    /// Added to `PATH` after the shims.
    pub path: Option<OsString>,
    pub variables: Vec<(&'static str, OsString)>,
}

impl Sandbox {
    pub fn new(name: &str) -> Self {
        let root = directory(name);
        // A space and a quote, as a home directory may have.
        let shims = root.join("it's shims");
        let output = ard(&["shims"]).arg(&shims).output().unwrap();
        assert_eq!(text(&output.stderr), "");
        assert!(output.status.success());
        fs::create_dir(root.join("work")).unwrap();
        Self {
            root,
            shims,
            path: None,
            variables: Vec::new(),
        }
    }

    pub fn work(&self) -> PathBuf {
        self.root.join("work")
    }

    pub fn write(&self, name: &str, content: impl AsRef<[u8]>) {
        fs::write(self.work().join(name), content).unwrap();
    }

    pub fn script(&self, name: &str, content: &str) {
        self.write(name, content);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::Permissions::from_mode(0o755);
            fs::set_permissions(self.work().join(name), mode).unwrap();
        }
    }

    /// The command that runs `script`, with the shims active if `entry` is
    /// given.
    pub fn command(&self, entry: Option<Entry>, shell: &Shell, script: &str) -> Command {
        let mut command = match entry {
            Some(Entry::Exec) => {
                let mut command = Command::new(env!("CARGO_BIN_EXE_ard"));
                command.arg("exec").arg("--shims").arg(&self.shims);
                command.arg("--").arg(&shell.program);
                command
            }
            _ => Command::new(&shell.program),
        };
        command.arg(shell.options).arg(script);
        isolate(&mut command);
        command.current_dir(self.work());
        // Startup files of the developer must not matter.
        command.env("HOME", self.work()).env("ZDOTDIR", self.work());
        command.env("LC_ALL", "C.UTF-8").env_remove("GREP_COLORS");
        if let Some(path) = &self.path {
            command.env("PATH", path);
        }
        for (name, value) in &self.variables {
            command.env(name, value);
        }
        if entry == Some(Entry::BashEnv) {
            self.activate(&mut command);
        }
        command
    }

    /// What `eval "$(ard env <dir>)"` does, taken from its JSON form.
    fn activate(&self, command: &mut Command) {
        let mut env = ard(&["env", "--json"]);
        env.arg(&self.shims);
        for (name, value) in &self.variables {
            env.env(name, value);
        }
        let output = env.output().unwrap();
        assert_eq!(text(&output.stderr), "");
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        for (name, value) in json["data"]["variables"].as_object().unwrap() {
            command.env(name, value.as_str().unwrap());
        }
        let path = self.path.clone();
        let path = path.unwrap_or_else(|| std::env::var_os("PATH").unwrap());
        let mut directories = vec![PathBuf::from(json["data"]["path_prefix"].as_str().unwrap())];
        directories.extend(std::env::split_paths(&path));
        command.env("PATH", std::env::join_paths(directories).unwrap());
    }

    pub fn run(&self, entry: Option<Entry>, capture: Capture, script: &str) -> Captured {
        collect(&mut self.command(entry, &bash(), script), capture)
    }
}

pub fn collect(command: &mut Command, capture: Capture) -> Captured {
    let lossy = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    match capture {
        Capture::TwoPipes => {
            let output = command.output().unwrap();
            Captured {
                stdout: lossy(&output.stdout),
                stderr: lossy(&output.stderr),
                code: output.status.code(),
            }
        }
        Capture::Merged => {
            let (mut reader, writer) = std::io::pipe().unwrap();
            command.stdout(writer.try_clone().unwrap()).stderr(writer);
            let mut child = command.spawn().unwrap();
            // Drops the writing ends that the command still holds.
            command.stdout(std::process::Stdio::null());
            command.stderr(std::process::Stdio::null());
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).unwrap();
            let code = child.wait().unwrap().code();
            merged(lossy(&bytes), code)
        }
        Capture::File => {
            let mut file = temporary_file();
            command.stdout(file.try_clone().unwrap());
            command.stderr(file.try_clone().unwrap());
            let code = command.status().unwrap().code();
            let mut bytes = Vec::new();
            file.rewind().unwrap();
            file.read_to_end(&mut bytes).unwrap();
            merged(lossy(&bytes), code)
        }
        #[cfg(unix)]
        Capture::Socket => {
            use std::os::fd::OwnedFd;
            use std::os::unix::net::UnixStream;
            let (mut reader, writer) = UnixStream::pair().unwrap();
            let writer = OwnedFd::from(writer);
            command.stdout(writer.try_clone().unwrap()).stderr(writer);
            let mut child = command.spawn().unwrap();
            command.stdout(std::process::Stdio::null());
            command.stderr(std::process::Stdio::null());
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).unwrap();
            let code = child.wait().unwrap().code();
            merged(lossy(&bytes), code)
        }
        #[cfg(unix)]
        Capture::Terminal => {
            let (mut master, terminal) = open_terminal();
            command.stdout(terminal.try_clone().unwrap());
            command.stderr(terminal.try_clone().unwrap());
            let mut child = command.spawn().unwrap();
            // Reading in parallel: the buffer of a terminal is small. The last
            // write end stays open, because macOS drops unread output with it.
            let reader = std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let mut chunk = [0; 4096];
                while !bytes.ends_with(END_OF_OUTPUT) {
                    let count = master.read(&mut chunk).unwrap();
                    bytes.extend_from_slice(&chunk[..count]);
                }
                bytes.truncate(bytes.len() - END_OF_OUTPUT.len());
                bytes
            });
            let code = child.wait().unwrap().code();
            let mut terminal = terminal;
            std::io::Write::write_all(&mut terminal, END_OF_OUTPUT).unwrap();
            let bytes = reader.join().unwrap();
            merged(lossy(&bytes).replace("\r\n", "\n"), code)
        }
    }
}

#[cfg(unix)]
const END_OF_OUTPUT: &[u8] = b"\x1eend\x1e";

fn merged(stdout: String, code: Option<i32>) -> Captured {
    Captured {
        stdout,
        stderr: String::new(),
        code,
    }
}

/// A file outside the directories that tests search.
pub fn temporary_file() -> fs::File {
    use std::sync::atomic::{AtomicU32, Ordering};
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let name = format!("capture-{}-{count}", std::process::id());
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let mut options = fs::OpenOptions::new();
    options.read(true).create_new(true);
    // Git Bash cannot write to a handle that only allows appending.
    options.append(cfg!(unix)).write(true);
    let file = options.open(&path).unwrap();
    #[cfg(unix)]
    fs::remove_file(path).unwrap();
    file
}

#[cfg(unix)]
fn open_terminal() -> (fs::File, fs::File) {
    use std::os::fd::FromRawFd;
    // On macOS, openpty can fail if two threads call it at the same time.
    static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = ONE_AT_A_TIME.lock();
    let (mut master, mut terminal) = (0, 0);
    let null = std::ptr::null_mut();
    // SAFETY: both descriptors are new and owned by the files returned.
    unsafe {
        let result = libc::openpty(&mut master, &mut terminal, null, null.cast(), null.cast());
        assert_eq!(result, 0);
        (
            fs::File::from_raw_fd(master),
            fs::File::from_raw_fd(terminal),
        )
    }
}
