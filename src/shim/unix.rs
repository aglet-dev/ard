//! What the shims need from Unix.

use std::ffi::{CString, OsStr, OsString};
use std::fs::{self, File, Metadata};
use std::io::{self, IsTerminal, PipeReader};
use std::mem::ManuallyDrop;
use std::os::fd::FromRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use super::stdout_id::Identity;

/// Standard streams, as bits, that were closed when the process started.
static CLOSED_STREAMS: AtomicU8 = AtomicU8::new(0);
static SIGPIPE_WAS_IGNORED: AtomicBool = AtomicBool::new(false);

/// Notes what the Rust runtime changes before `main`: it ignores SIGPIPE and
/// opens /dev/null for closed standard streams. The program has to run this
/// before the runtime starts, so that `hand_over` can undo both.
pub extern "C" fn note_startup_state() {
    for fd in 0..3 {
        // SAFETY: F_GETFD only looks the descriptor up.
        if unsafe { libc::fcntl(fd, libc::F_GETFD) } == -1 {
            CLOSED_STREAMS.fetch_or(1 << fd, Ordering::Relaxed);
        }
    }
    // SAFETY: a null new action makes sigaction only report the current one.
    let ignored = unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        libc::sigaction(libc::SIGPIPE, std::ptr::null(), &mut action) == 0
            && action.sa_sigaction == libc::SIG_IGN
    };
    SIGPIPE_WAS_IGNORED.store(ignored, Ordering::Relaxed);
}

fn was_closed(stream: i32) -> bool {
    CLOSED_STREAMS.load(Ordering::Relaxed) & (1 << stream) != 0
}

fn stream_metadata(stream: i32) -> Option<Metadata> {
    if was_closed(stream) {
        return None;
    }
    // SAFETY: the runtime keeps descriptors 0 to 2 open, and ManuallyDrop
    // leaves this one open too.
    let file = ManuallyDrop::new(unsafe { File::from_raw_fd(stream) });
    file.metadata().ok()
}

fn identity(metadata: &Metadata) -> Identity {
    Identity {
        volume: metadata.dev(),
        file: metadata.ino().into(),
    }
}

/// Identity of standard stream 0, 1 or 2.
pub fn stream_identity(stream: i32) -> Option<Identity> {
    stream_metadata(stream).as_ref().map(identity)
}

pub fn file_identity(path: &Path) -> Option<Identity> {
    fs::metadata(path).ok().as_ref().map(identity)
}

pub fn stdout_is_a_file() -> bool {
    stream_metadata(1).is_some_and(|metadata| metadata.is_file())
}

/// Whether standard output is a file that no directory lists any more.
pub fn stdout_is_deleted() -> bool {
    stream_metadata(1).is_some_and(|metadata| metadata.nlink() == 0)
}

pub fn stdout_is_a_terminal() -> bool {
    io::stdout().is_terminal()
}

/// Path of the file that is standard output.
pub fn stdout_path() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    return fs::read_link("/proc/self/fd/1").ok();
    #[cfg(target_os = "macos")]
    {
        let mut buffer = vec![0u8; libc::PATH_MAX as usize];
        // SAFETY: F_GETPATH writes at most PATH_MAX bytes, with a final NUL.
        if unsafe { libc::fcntl(1, libc::F_GETPATH, buffer.as_mut_ptr()) } == -1 {
            return None;
        }
        buffer.truncate(buffer.iter().position(|byte| *byte == 0)?);
        return Some(OsStr::from_bytes(&buffer).into());
    }
    #[allow(unreachable_code)]
    None
}

pub fn is_running(process: u32) -> bool {
    let Ok(process) = i32::try_from(process) else {
        return false;
    };
    // SAFETY: signal 0 only checks that the process exists.
    let found = unsafe { libc::kill(process, 0) } == 0;
    found || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Whether `process` is this one, before `hand_over` replaced its program.
pub fn was_replaced_by_this(process: u32) -> bool {
    process == std::process::id()
}

pub fn is_parent(process: u32) -> bool {
    process == std::os::unix::process::parent_id()
}

pub fn is_runnable(path: &Path) -> bool {
    let is_file = fs::metadata(path).is_ok_and(|metadata| metadata.is_file());
    let Ok(path) = c_string(path.as_os_str()) else {
        return false;
    };
    // SAFETY: the path is a valid C string.
    is_file && unsafe { libc::access(path.as_ptr(), libc::X_OK) } == 0
}

pub fn file_name(command: &str) -> OsString {
    command.into()
}

pub fn other_locations(_command: &str) -> Vec<PathBuf> {
    Vec::new()
}

/// Makes the program available under another path.
pub fn link_program(program: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(program, link)
}

fn c_string(text: &OsStr) -> io::Result<CString> {
    Ok(CString::new(text.as_bytes())?)
}

/// Replaces this process with `program`. The new program finds everything as
/// the shell left it: arguments with their first element, environment,
/// descriptors and signals. Returns only on failure.
pub fn hand_over(program: &Path, args: &[OsString]) -> io::Error {
    match try_hand_over(program, args) {
        Ok(never) => match never {},
        Err(error) => error,
    }
}

/// Like `hand_over`, with the program looked up as a shell does.
pub fn hand_over_by_name(command: &[OsString]) -> io::Error {
    let name = Path::new(&command[0]);
    if command[0].as_bytes().contains(&b'/') {
        return hand_over(name, command);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = std::env::split_paths(&path).map(|directory| directory.join(name));
    match found.into_iter().find(|program| is_runnable(program)) {
        Some(program) => hand_over(&program, command),
        None => io::ErrorKind::NotFound.into(),
    }
}

fn try_hand_over(program: &Path, args: &[OsString]) -> io::Result<std::convert::Infallible> {
    let program = c_string(program.as_os_str())?;
    let args: Vec<CString> = args
        .iter()
        .map(|arg| c_string(arg))
        .collect::<Result<_, _>>()?;
    let execute = |program: &CString, args: &[&CString]| {
        let mut pointers: Vec<_> = args.iter().map(|arg| arg.as_ptr()).collect();
        pointers.push(std::ptr::null());
        // SAFETY: both are valid C strings, and the array ends with null.
        unsafe { libc::execv(program.as_ptr(), pointers.as_ptr()) };
        io::Error::last_os_error()
    };
    for stream in (0..3).filter(|stream| was_closed(*stream)) {
        // SAFETY: this is the /dev/null that the runtime opened.
        unsafe { libc::close(stream) };
    }
    if !SIGPIPE_WAS_IGNORED.load(Ordering::Relaxed) {
        // SAFETY: restores the default action.
        unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    }
    let mut error = execute(&program, &args.iter().collect::<Vec<_>>());
    if error.raw_os_error() == Some(libc::ENOEXEC) {
        // A script without `#!`, which shells run themselves.
        let shell = c"/bin/sh".to_owned();
        let args: Vec<_> = [&shell, &program].into_iter().chain(&args[1..]).collect();
        error = execute(&shell, &args);
    }
    Err(error)
}

/// A system command whose output is collected.
pub struct Running(Child);

/// Starts `program` with its output in a pipe, and also its error output if
/// `with_stderr` is set. One pipe keeps the two in order.
pub fn start(
    program: &Path,
    args: &[OsString],
    with_stderr: bool,
) -> io::Result<(Running, PipeReader)> {
    let (reader, writer) = io::pipe()?;
    let mut command = Command::new(program);
    command.arg0(&args[0]).args(&args[1..]);
    if with_stderr {
        command.stderr(writer.try_clone()?);
    }
    let child = command.stdout(writer).spawn()?;
    Ok((Running(child), reader))
}

impl Running {
    pub fn stop(&mut self) {
        // It may have ended by itself.
        let _ = self.0.kill();
    }

    /// Exit code, as a shell reports it.
    pub fn wait(&mut self) -> io::Result<i32> {
        let status = self.0.wait()?;
        let by_signal = || status.signal().map(|signal| 128 + signal);
        Ok(status.code().or_else(by_signal).unwrap_or(1))
    }
}
