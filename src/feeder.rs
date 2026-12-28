//! Who feeds standard input, for commands that can do without it.
//!
//! `make | ard search x` means the output of `make`. But programs that run
//! commands often leave a pipe or a socket there that nobody writes to, or one
//! that belongs to someone else: the rest of a script that a shell reads, the
//! lines of a `while read` loop, or the messages of a server. What is in it
//! cannot tell these apart, and to wait for it can take forever. Who made it
//! can: a pipe that a shell made for this process is part of a pipeline, and one
//! that the parent process has as its own standard input was only passed on.
//!
//! Where a shell made it for a loop, a function or a group of commands around
//! this process, both can be meant: `make | { ard search x; }` wants the output,
//! and `while read dir; do (cd $dir && ard search x); done` the directory. That
//! is told as unclear, because either guess would look like a good answer.

use std::io::{self, IsTerminal};
use std::time::Duration;

/// How long a program that is no shell gets to write its first byte. Those that
/// have input for a command write it at once.
const PATIENCE: Duration = Duration::from_millis(250);

/// Processes above this one to look at.
#[cfg(unix)]
const MAX_ANCESTORS: usize = 16;

/// They make a pipe or open a file for one command because someone wrote so.
const SHELLS: [&str; 22] = [
    "sh",
    "bash",
    "zsh",
    "dash",
    "ash",
    "ksh",
    "ksh93",
    "mksh",
    "oksh",
    "lksh",
    "pdksh",
    "yash",
    "fish",
    "csh",
    "tcsh",
    "busybox",
    "nu",
    "elvish",
    "xonsh",
    "cmd",
    "powershell",
    "pwsh",
];

/// They run one command, which gets their standard input.
#[cfg(unix)]
const WRAPPERS: [&str; 10] = [
    "timeout", "gtimeout", "time", "gtime", "sudo", "doas", "flock", "strace", "ltrace", "chronic",
];

/// What a command searches if no path is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Standard input. It is read to its end, however long that takes.
    Stdin,
    /// The current directory.
    Directory(Option<Unread>),
    /// Either could be meant, and the user has to say which.
    Unclear,
}

/// Something that could be standard input was there, but is not used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unread {
    /// It ended without a byte.
    Empty,
    /// Nothing had come when it was looked at.
    Silent,
    /// There is something in it.
    Waiting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(windows, allow(dead_code))]
enum Feeder {
    /// A pipe of a shell, or a file that it opened, for this process.
    Shell,
    /// Another program started this process and holds the other end.
    Launcher,
    /// The parent process had it before, and it is meant for that one: the
    /// script that a shell reads, or the input of some other program.
    Shared,
    /// A shell made it for a loop, a function, a script or a group of commands,
    /// and this process is a part of that.
    Group,
    /// A shell around this process has it too, and got it from a program that is
    /// no shell. Most of these leave a pipe there without meaning anything.
    Inherited,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Waiting,
    Ended,
    Silent,
}

/// Decides between standard input and the current directory. `asks_for_directory`
/// is set if the command has options that only make sense for one.
pub fn choose(asks_for_directory: bool) -> Source {
    sys::look(asks_for_directory)
}

/// `state` looks at standard input and waits up to the time that it is given.
fn decide(
    feeder: Feeder,
    asks_for_directory: bool,
    state: impl FnOnce(Duration) -> State,
) -> Source {
    if feeder == Feeder::Shared || asks_for_directory {
        return Source::Directory(match state(Duration::ZERO) {
            // Whatever it was for, there is nothing to miss.
            State::Ended => None,
            // The options leave no doubt, unless a pipeline contradicts them.
            State::Silent
                if asks_for_directory && !matches!(feeder, Feeder::Shell | Feeder::Group) =>
            {
                None
            }
            State::Silent => Some(Unread::Silent),
            State::Waiting => Some(Unread::Waiting),
        });
    }
    match feeder {
        Feeder::Shell => return Source::Stdin,
        // Not even that it is empty tells anything: the command in front may have
        // printed nothing, or a loop may be at its last line.
        Feeder::Group => return Source::Unclear,
        Feeder::Inherited => {
            // Without a wait, which every command of some agents would have.
            return match state(Duration::ZERO) {
                State::Waiting => Source::Unclear,
                State::Ended => Source::Directory(Some(Unread::Empty)),
                State::Silent => Source::Directory(Some(Unread::Silent)),
            };
        }
        Feeder::Launcher | Feeder::Shared => {}
    }
    match state(PATIENCE) {
        State::Waiting => Source::Stdin,
        State::Ended => Source::Directory(Some(Unread::Empty)),
        State::Silent => Source::Directory(Some(Unread::Silent)),
    }
}

/// `name` is that of a program, as the system lists it.
fn is_shell(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    SHELLS.contains(&name.trim_start_matches('-'))
}

/// Whether a shell with these arguments, the first being its own name, takes its
/// commands from standard input, as in `curl … | sh`.
#[cfg(unix)]
fn reads_commands(args: &[Vec<u8>]) -> bool {
    let mut args = args.iter().skip(1).map(Vec::as_slice);
    while let Some(arg) = args.next() {
        match arg {
            b"--rcfile" | b"--init-file" => {
                args.next();
            }
            b"-" | b"--" => return args.next().is_none(),
            [b'-', b'-', ..] => {}
            [b'-' | b'+', letters @ ..] => {
                if arg[0] == b'-' && letters.contains(&b'c') {
                    return false;
                }
                if arg[0] == b'-' && letters.contains(&b's') {
                    return true;
                }
                // `-o pipefail`, also as in `-eo pipefail`.
                if matches!(letters.last(), Some(b'o' | b'O')) {
                    args.next();
                }
            }
            // A script.
            _ => return false,
        }
    }
    true
}

#[cfg(unix)]
mod sys {
    use std::fs::{File, Metadata};
    use std::mem::ManuallyDrop;
    use std::os::fd::FromRawFd;
    use std::os::unix::fs::FileTypeExt;

    use super::*;

    pub fn look(asks_for_directory: bool) -> Source {
        // SAFETY: the runtime keeps descriptor 0 open, and ManuallyDrop leaves
        // it open too.
        let stdin = ManuallyDrop::new(unsafe { File::from_raw_fd(0) });
        let Ok(metadata) = stdin.metadata() else {
            return Source::Directory(None);
        };
        let kind = metadata.file_type();
        if metadata.is_file() {
            // `< file`, where the shell may have read a part of it.
            return decide(feeder(&metadata), asks_for_directory, |_| {
                // SAFETY: only asks for the position.
                let position = unsafe { libc::lseek(0, 0, libc::SEEK_CUR) };
                if u64::try_from(position).is_ok_and(|position| position >= metadata.len()) {
                    State::Ended
                } else {
                    State::Waiting
                }
            });
        }
        if !kind.is_fifo() && !kind.is_socket() {
            return Source::Directory(None);
        }
        decide(feeder(&metadata), asks_for_directory, state)
    }

    fn state(patience: Duration) -> State {
        let mut poll = libc::pollfd {
            fd: 0,
            events: libc::POLLIN,
            revents: 0,
        };
        let wait = patience.as_millis() as i32;
        // SAFETY: `poll` is one valid entry.
        if unsafe { libc::poll(&mut poll, 1, wait) } < 1 {
            return State::Silent;
        }
        let mut bytes: libc::c_int = 0;
        // SAFETY: the request writes one c_int.
        let is_known = unsafe { libc::ioctl(0, libc::FIONREAD as _, &mut bytes) } == 0;
        if is_known && bytes == 0 {
            State::Ended
        } else {
            State::Waiting
        }
    }

    /// Standard input of another process.
    enum Stdin {
        Same,
        Other,
        Unknown,
    }

    /// A descriptor of another process that can be read from.
    struct Readable {
        number: i32,
        is_device: bool,
        ends_with_exec: bool,
        /// Tells its pipe from others, if it is one.
        pipe: Option<u64>,
    }

    struct Process {
        pid: i32,
        parent: i32,
        name: String,
        args: Vec<Vec<u8>>,
    }

    impl Process {
        fn find(pid: i32) -> Option<Self> {
            let (name, parent) = process(pid)?;
            let args = arguments(pid);
            Some(Self {
                pid,
                parent,
                name,
                args,
            })
        }

        /// The system may list a script under its own name.
        fn is_shell(&self) -> bool {
            is_shell(&self.name) || is_shell(&self.program())
        }

        fn is(&self, name: &str) -> bool {
            self.name == name || self.program().trim_start_matches('-') == name
        }

        /// The name that it was called by.
        fn program(&self) -> String {
            let path = self.args.first().map(|path| String::from_utf8_lossy(path));
            let path = path.unwrap_or_default();
            path.rsplit('/').next().unwrap_or_default().to_owned()
        }
    }

    fn feeder(own: &Metadata) -> Feeder {
        // SAFETY: has no conditions.
        let mut pid = unsafe { libc::getppid() };
        // The last one that has the same input.
        let mut shell: Option<Process> = None;
        for _ in 0..MAX_ANCESTORS {
            // Without a parent, as for the first process in a container.
            let Some(process) = Process::find(pid) else {
                return match shell {
                    Some(shell) if reads_commands(&shell.args) => Feeder::Shared,
                    Some(_) => Feeder::Inherited,
                    None => Feeder::Launcher,
                };
            };
            // A shell that only made a copy of itself, as for each part of a
            // pipeline, has the arguments of that shell, but not its input.
            if let Some(shell) = &shell
                && shell.args != process.args
                && reads_commands(&shell.args)
            {
                return Feeder::Shared;
            }
            match stdin_of(pid, own) {
                Stdin::Same => {
                    pid = process.parent;
                    if process.is_shell() {
                        if has_put_aside_input(&process, own) {
                            return Feeder::Group;
                        }
                        shell = Some(process);
                    } else if !WRAPPERS.contains(&process.name.as_str()) {
                        return Feeder::Shared;
                    }
                }
                Stdin::Other if process.is_shell() => {
                    return shell.map_or(Feeder::Shell, |_| Feeder::Group);
                }
                Stdin::Other | Stdin::Unknown => {
                    return match shell {
                        // One that had no input at all has nothing to put aside.
                        Some(shell) if feeds(&shell) => Feeder::Group,
                        Some(_) => Feeder::Inherited,
                        None => Feeder::Launcher,
                    };
                }
            }
        }
        Feeder::Shared
    }

    /// Whether this shell got other input, and has this one only for a part of
    /// its commands, as in `{ …; } < file`. zsh runs the last part of a pipeline
    /// that way, too. The other input is then at a higher number, to be put back.
    fn has_put_aside_input(shell: &Process, own: &Metadata) -> bool {
        // Shells make nothing else, while programs also hand out sockets.
        if !own.file_type().is_fifo() && !own.is_file() {
            return false;
        }
        // What a program left open before it started the shell is open here, too,
        // while a shell keeps what it puts aside from its children.
        let is_inherited = |number: i32| {
            // SAFETY: only asks whether there is such a descriptor.
            unsafe { libc::fcntl(number, libc::F_GETFD) != -1 }
        };
        let mut found = readable(shell.pid);
        found.retain(|one| one.number >= 10 && one.number != 255 && !is_inherited(one.number));
        found.sort_by_key(|one| one.number);
        // The first is what zsh reads commands from: the terminal, or /dev/null
        // for `-c`. In bash, that is at 255.
        if shell.is("zsh") && found.first().is_some_and(|one| one.is_device) {
            found.remove(0);
        }
        // bash opens `<(…)` for the next command, and nothing else.
        if shell.is("bash") {
            found.retain(|one| one.ends_with_exec);
        }
        // What a child writes is for the shell to read, as in `$(…)`.
        let written: Vec<u64> = children(shell.pid).into_iter().filter_map(output).collect();
        let is_written = |one: &Readable| one.pipe.is_some_and(|pipe| written.contains(&pipe));
        found.iter().any(|one| !is_written(one))
    }

    /// Whether a child of this shell writes into the pipe.
    fn feeds(shell: &Process) -> bool {
        let Some(own) = input() else {
            return false;
        };
        let children = children(shell.pid).into_iter();
        children.filter_map(output).any(|pipe| pipe == own)
    }

    /// Name and parent of a process.
    #[cfg(not(target_os = "macos"))]
    fn process(pid: i32) -> Option<(String, i32)> {
        let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
        let stat = String::from_utf8_lossy(&stat);
        // `12 (name) S 11 ...`, and the name can hold anything.
        let (start, rest) = stat.rsplit_once(')')?;
        let (_, name) = start.split_once('(')?;
        let parent = rest.split_whitespace().nth(1)?.parse().ok()?;
        Some((name.to_owned(), parent))
    }

    /// Empty if they cannot be read, or if the process has ended.
    #[cfg(not(target_os = "macos"))]
    fn arguments(pid: i32) -> Vec<Vec<u8>> {
        let line = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let line = line.strip_suffix(b"\0").unwrap_or(&line);
        if line.is_empty() {
            return Vec::new();
        }
        line.split(|byte| *byte == 0).map(<[u8]>::to_vec).collect()
    }

    #[cfg(not(target_os = "macos"))]
    fn children(pid: i32) -> Vec<i32> {
        let list = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"));
        let list = list.unwrap_or_default();
        let pids = list.split_whitespace();
        pids.filter_map(|pid| pid.parse().ok()).collect()
    }

    /// The descriptors that can be read from, except for regular files, as a
    /// script that a shell reads is one.
    #[cfg(not(target_os = "macos"))]
    fn readable(pid: i32) -> Vec<Readable> {
        let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            return Vec::new();
        };
        let found = entries.filter_map(|entry| {
            let entry = entry.ok()?;
            let number: i32 = entry.file_name().to_str()?.parse().ok()?;
            let metadata = std::fs::metadata(entry.path()).ok()?;
            let info = std::fs::read_to_string(format!("/proc/{pid}/fdinfo/{number}")).ok()?;
            let flags = info.lines().find_map(|line| line.strip_prefix("flags:"))?;
            let flags = i32::from_str_radix(flags.trim(), 8).ok()?;
            let is_readable = flags & libc::O_ACCMODE != libc::O_WRONLY;
            (is_readable && !metadata.is_file()).then(|| Readable {
                number,
                is_device: metadata.file_type().is_char_device(),
                ends_with_exec: flags & libc::O_CLOEXEC != 0,
                pipe: pipe(&metadata),
            })
        });
        found.collect()
    }

    #[cfg(not(target_os = "macos"))]
    fn pipe(metadata: &Metadata) -> Option<u64> {
        use std::os::unix::fs::MetadataExt;

        metadata.file_type().is_fifo().then(|| metadata.ino())
    }

    /// The pipe on standard input of this process.
    #[cfg(not(target_os = "macos"))]
    fn input() -> Option<u64> {
        pipe(&std::fs::metadata("/proc/self/fd/0").ok()?)
    }

    /// The pipe that a process has as its standard output.
    #[cfg(not(target_os = "macos"))]
    fn output(pid: i32) -> Option<u64> {
        pipe(&std::fs::metadata(format!("/proc/{pid}/fd/1")).ok()?)
    }

    #[cfg(not(target_os = "macos"))]
    fn stdin_of(pid: i32, own: &Metadata) -> Stdin {
        use std::os::unix::fs::MetadataExt;

        match std::fs::metadata(format!("/proc/{pid}/fd/0")) {
            Ok(its) if (its.dev(), its.ino()) == (own.dev(), own.ino()) => Stdin::Same,
            Ok(_) => Stdin::Other,
            // Closed, or a file that was deleted since.
            Err(error) if error.kind() == io::ErrorKind::NotFound => Stdin::Other,
            Err(_) => Stdin::Unknown,
        }
    }

    #[cfg(target_os = "macos")]
    fn process(pid: i32) -> Option<(String, i32)> {
        // SAFETY: the structure is plain data, and its size is given.
        let info = unsafe {
            let mut info: libc::proc_bsdinfo = std::mem::zeroed();
            let size = size_of::<libc::proc_bsdinfo>() as i32;
            let target = (&raw mut info).cast();
            let length = libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, target, size);
            (length == size).then_some(info)
        }?;
        let name = info.pbi_comm.iter().map(|byte| *byte as u8);
        let name: Vec<u8> = name.take_while(|byte| *byte != 0).collect();
        let name = String::from_utf8_lossy(&name).into_owned();
        Some((name, i32::try_from(info.pbi_ppid).ok()?))
    }

    #[cfg(target_os = "macos")]
    fn arguments(pid: i32) -> Vec<Vec<u8>> {
        let ask = |name: &mut [libc::c_int], target: *mut libc::c_void, size: &mut usize| {
            let count = name.len() as libc::c_uint;
            // SAFETY: the target has the size given.
            let result = unsafe {
                libc::sysctl(
                    name.as_mut_ptr(),
                    count,
                    target,
                    size,
                    std::ptr::null_mut(),
                    0,
                )
            };
            result == 0
        };
        let mut limit: libc::c_int = 0;
        let mut size = size_of::<libc::c_int>();
        let mut name = [libc::CTL_KERN, libc::KERN_ARGMAX];
        if !ask(&mut name, (&raw mut limit).cast(), &mut size) {
            return Vec::new();
        }
        let mut buffer = vec![0_u8; usize::try_from(limit).unwrap_or_default()];
        let mut size = buffer.len();
        let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
        if !ask(&mut name, buffer.as_mut_ptr().cast(), &mut size) {
            return Vec::new();
        }
        buffer.truncate(size);
        // The number of arguments, the path of the program, NULs up to a
        // multiple of eight, then the arguments and the variables.
        let Some((count, rest)) = buffer.split_first_chunk() else {
            return Vec::new();
        };
        let count = usize::try_from(i32::from_ne_bytes(*count)).unwrap_or_default();
        let path = rest
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(rest.len());
        let rest = &rest[path..];
        let start = rest.iter().position(|byte| *byte != 0);
        let rest = &rest[start.unwrap_or(rest.len())..];
        let args = rest.split(|byte| *byte == 0).take(count);
        args.map(<[u8]>::to_vec).collect()
    }

    #[cfg(target_os = "macos")]
    fn children(pid: i32) -> Vec<i32> {
        let mut pids = [0_i32; 512];
        let size = size_of_val(&pids) as i32;
        // SAFETY: the buffer has the size given.
        let count = unsafe { libc::proc_listchildpids(pid, pids.as_mut_ptr().cast(), size) };
        let count = usize::try_from(count).unwrap_or_default();
        // Whether this counts numbers or bytes is not documented.
        let found = pids.iter().take(count);
        found.copied().filter(|pid| *pid > 0).collect()
    }

    /// As above.
    #[cfg(target_os = "macos")]
    fn readable(pid: i32) -> Vec<Readable> {
        // From <sys/proc_info.h>: numbers and types, of 4 bytes each. The types
        // are those of `proc_pidfdinfo`, but for sockets.
        const LIST: i32 = 1;
        const READ: u32 = 1;
        const ENDS_WITH_EXEC: u32 = 2;
        const SOCKET_TYPE: i32 = 2;
        let mut list = [[0_i32; 2]; 1024];
        let size = size_of_val(&list) as i32;
        // SAFETY: the buffer has the size given.
        let length = unsafe { libc::proc_pidinfo(pid, LIST, 0, list.as_mut_ptr().cast(), size) };
        let count = usize::try_from(length).unwrap_or_default() / size_of::<[i32; 2]>();
        let found = list.iter().take(count).filter_map(|[number, kind]| {
            let flavor = match *kind {
                VNODE => VNODE,
                SOCKET_TYPE => SOCKET,
                PIPE => PIPE,
                _ => return None,
            };
            let info = descriptor(pid, *number, flavor).ok()?;
            let flags = u32::from_ne_bytes(info.first_chunk().copied()?);
            let status = u32::from_ne_bytes(info[4..].first_chunk().copied()?);
            // `vst_mode` follows the device number in `vinfo_stat`.
            let mode = u16::from_ne_bytes(info[28..].first_chunk().copied()?);
            let mode = mode & libc::S_IFMT;
            let is_file = flavor == VNODE && mode == libc::S_IFREG;
            let is_device = flavor == VNODE && mode == libc::S_IFCHR;
            (flags & READ != 0 && !is_file).then(|| Readable {
                number: *number,
                is_device,
                ends_with_exec: status & ENDS_WITH_EXEC != 0,
                pipe: (flavor == PIPE).then(|| self::number(&info, IDENTITY)),
            })
        });
        found.collect()
    }

    /// From <sys/proc_info.h>. What the kernel tells about any descriptor starts
    /// with `proc_fileinfo` (24 bytes) and `vinfo_stat` (136 bytes).
    #[cfg(target_os = "macos")]
    const IDENTITY: usize = 24 + 136;
    #[cfg(target_os = "macos")]
    const VNODE: i32 = 1;
    #[cfg(target_os = "macos")]
    const SOCKET: i32 = 3;
    #[cfg(target_os = "macos")]
    const PIPE: i32 = 6;

    #[cfg(target_os = "macos")]
    fn descriptor(pid: i32, fd: i32, flavor: i32) -> io::Result<[u8; 2048]> {
        let mut buffer = [0_u8; 2048];
        let size = buffer.len() as i32;
        // SAFETY: the buffer has the size given, which is enough for what is told
        // about a file, a pipe or a socket.
        let length =
            unsafe { libc::proc_pidfdinfo(pid, fd, flavor, buffer.as_mut_ptr().cast(), size) };
        if length <= 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(buffer)
    }

    #[cfg(target_os = "macos")]
    fn number(buffer: &[u8], at: usize) -> u64 {
        let bytes = buffer[at..].first_chunk().copied();
        u64::from_ne_bytes(bytes.unwrap_or_default())
    }

    /// The two ends of a pipe have different names. Here it is that of the end to
    /// read from.
    #[cfg(target_os = "macos")]
    fn input() -> Option<u64> {
        // SAFETY: has no conditions.
        let info = descriptor(unsafe { libc::getpid() }, 0, PIPE).ok()?;
        Some(number(&info, IDENTITY)).filter(|end| *end != 0)
    }

    /// The end to write to names the other one next to itself.
    #[cfg(target_os = "macos")]
    fn output(pid: i32) -> Option<u64> {
        let info = descriptor(pid, 1, PIPE).ok()?;
        Some(number(&info, IDENTITY + 8)).filter(|end| *end != 0)
    }

    #[cfg(target_os = "macos")]
    fn stdin_of(pid: i32, own: &Metadata) -> Stdin {
        let kind = own.file_type();
        let flavor = if kind.is_fifo() {
            PIPE
        } else if kind.is_socket() {
            SOCKET
        } else {
            VNODE
        };
        let identity = |pid: i32| -> io::Result<(u32, u64)> {
            let buffer = descriptor(pid, 0, flavor)?;
            // `vst_dev` and `vst_ino`, or `pipe_handle`, or `soi_so`.
            Ok(match flavor {
                VNODE => (number(&buffer, 24) as u32, number(&buffer, 32)),
                _ => (0, number(&buffer, IDENTITY)),
            })
        };
        // SAFETY: has no conditions.
        let Ok(own) = identity(unsafe { libc::getpid() }) else {
            return Stdin::Unknown;
        };
        match identity(pid) {
            Ok(its) if its == own => Stdin::Same,
            Ok(_) => Stdin::Other,
            // It has none, or one of another kind.
            Err(error) if matches!(error.raw_os_error(), Some(libc::EBADF | libc::ENOTSUP)) => {
                Stdin::Other
            }
            Err(_) => Stdin::Unknown,
        }
    }
}

#[cfg(windows)]
mod sys {
    use std::collections::HashMap;
    use std::ptr::null_mut;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Instant;

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_BROKEN_PIPE, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_CURRENT, FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileSizeEx, GetFileType, SetFilePointerEx,
    };
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_INPUT_HANDLE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Pipes::{GetNamedPipeServerProcessId, PeekNamedPipe};

    use super::*;

    const STEP: Duration = Duration::from_millis(10);

    /// Even the type of a pipe cannot be asked for while another process waits
    /// for something to read from it. So this is done aside, and if there is no
    /// answer, somebody else is reading.
    pub fn look(asks_for_directory: bool) -> Source {
        let (sender, answer) = mpsc::channel();
        thread::spawn(move || sender.send(examine(asks_for_directory)));
        let answer = answer.recv_timeout(4 * PATIENCE);
        answer.unwrap_or(Source::Directory(Some(Unread::Silent)))
    }

    fn examine(asks_for_directory: bool) -> Source {
        // SAFETY: only looks the handle up.
        let stdin = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        if stdin.is_null() || stdin == INVALID_HANDLE_VALUE {
            return Source::Directory(None);
        }
        // SAFETY: the handle stays open as long as the process.
        match unsafe { GetFileType(stdin) } {
            FILE_TYPE_DISK => {
                // Who opened it cannot be told.
                decide(Feeder::Launcher, asks_for_directory, |_| rest_of(stdin))
            }
            // The terminal of Git Bash is a pipe as well.
            FILE_TYPE_PIPE if !io::stdin().is_terminal() => {
                decide(feeder(stdin), asks_for_directory, |patience| {
                    state(stdin, patience)
                })
            }
            _ => Source::Directory(None),
        }
    }

    fn rest_of(file: HANDLE) -> State {
        let (mut size, mut position) = (0, 0);
        // SAFETY: both write one number, and the position is left as it is.
        let is_known = unsafe {
            GetFileSizeEx(file, &mut size) != 0
                && SetFilePointerEx(file, 0, &mut position, FILE_CURRENT) != 0
        };
        if is_known && position >= size {
            State::Ended
        } else {
            State::Waiting
        }
    }

    fn state(pipe: HANDLE, patience: Duration) -> State {
        let end = Instant::now() + patience;
        loop {
            let mut bytes = 0;
            // SAFETY: only the number of bytes is asked for.
            let is_open = unsafe {
                PeekNamedPipe(pipe, null_mut(), 0, null_mut(), &mut bytes, null_mut()) != 0
            };
            if bytes > 0 {
                return State::Waiting;
            }
            // SAFETY: has no conditions.
            if !is_open && unsafe { GetLastError() } == ERROR_BROKEN_PIPE {
                return State::Ended;
            }
            if Instant::now() >= end {
                return State::Silent;
            }
            thread::sleep(STEP);
        }
    }

    /// The system knows which process made a pipe, but not which others have it
    /// as their standard input.
    fn feeder(pipe: HANDLE) -> Feeder {
        let mut maker = 0;
        // SAFETY: writes one number. The pipes of shells have no name of their
        // own, but are of the same kind.
        let is_known = unsafe { GetNamedPipeServerProcessId(pipe, &mut maker) } != 0;
        let processes = processes();
        let Some((name, _)) = processes.get(&maker).filter(|_| is_known) else {
            return Feeder::Launcher;
        };
        let parent = processes.get(&std::process::id());
        if is_shell(name) {
            Feeder::Shell
        } else if parent.is_some_and(|(_, parent)| *parent == maker) {
            Feeder::Launcher
        } else {
            Feeder::Shared
        }
    }

    /// Name and parent of all processes.
    fn processes() -> HashMap<u32, (String, u32)> {
        let mut found = HashMap::new();
        // SAFETY: the structure is plain data that holds its size, and the
        // snapshot is closed once.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return found;
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            let mut is_there = Process32FirstW(snapshot, &mut entry) != 0;
            while is_there {
                let name = entry.szExeFile.split(|unit| *unit == 0).next();
                let name = String::from_utf16_lossy(name.unwrap_or_default());
                found.insert(entry.th32ProcessID, (name, entry.th32ParentProcessID));
                is_there = Process32NextW(snapshot, &mut entry) != 0;
            }
            CloseHandle(snapshot);
        }
        found
    }
}

/// Whether someone would have to type the input.
pub fn is_typed() -> bool {
    io::stdin().is_terminal()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_meant_for_this_process_is_read() {
        use Source::{Directory, Stdin, Unclear};
        let table = [
            // A pipeline, however long the command in front of it takes.
            (Feeder::Shell, State::Waiting, Stdin),
            (Feeder::Shell, State::Silent, Stdin),
            (Feeder::Shell, State::Ended, Stdin),
            (Feeder::Launcher, State::Waiting, Stdin),
            (
                Feeder::Launcher,
                State::Silent,
                Directory(Some(Unread::Silent)),
            ),
            (
                Feeder::Launcher,
                State::Ended,
                Directory(Some(Unread::Empty)),
            ),
            (
                Feeder::Shared,
                State::Waiting,
                Directory(Some(Unread::Waiting)),
            ),
            (
                Feeder::Shared,
                State::Silent,
                Directory(Some(Unread::Silent)),
            ),
            (Feeder::Shared, State::Ended, Directory(None)),
            (Feeder::Group, State::Waiting, Unclear),
            (Feeder::Group, State::Silent, Unclear),
            (Feeder::Group, State::Ended, Unclear),
            (Feeder::Inherited, State::Waiting, Unclear),
            (
                Feeder::Inherited,
                State::Silent,
                Directory(Some(Unread::Silent)),
            ),
            (
                Feeder::Inherited,
                State::Ended,
                Directory(Some(Unread::Empty)),
            ),
        ];
        for (feeder, state, expected) in table {
            let found = decide(feeder, false, |_| state);
            assert_eq!(found, expected, "{feeder:?} {state:?}");
            let found = decide(feeder, true, |_| state);
            let unread = match (feeder, state) {
                (_, State::Waiting) => Some(Unread::Waiting),
                (Feeder::Shell | Feeder::Group, State::Silent) => Some(Unread::Silent),
                _ => None,
            };
            assert_eq!(found, Directory(unread), "{feeder:?} {state:?}");
        }
    }

    #[test]
    fn shells_are_known_by_the_names_that_systems_give() {
        for name in ["bash", "-zsh", "sh", "cmd.exe", "PowerShell.EXE", "pwsh"] {
            assert!(is_shell(name), "{name}");
        }
        for name in ["node", "python3", "ssh", "bashful", "", "sshd-session"] {
            assert!(!is_shell(name), "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_shell_reads_commands_unless_it_got_some() {
        let reads = |line: &str| {
            let args = line.split(' ').map(|arg| arg.as_bytes().to_vec());
            reads_commands(&args.collect::<Vec<_>>())
        };
        for line in [
            "bash",
            "-zsh",
            "bash -s",
            "bash -s -- a b",
            "sh -e -",
            "bash -eo pipefail",
            "bash --norc --rcfile file -i",
            "bash +o posix -x",
        ] {
            assert!(reads(line), "{line}");
        }
        for line in [
            "bash -c x",
            "bash -lc x",
            "bash -eo pipefail -c x",
            "sh script.sh",
            "bash -x script.sh -s",
            "bash -o pipefail script.sh",
            "bash -- script.sh",
        ] {
            assert!(!reads(line), "{line}");
        }
    }
}
