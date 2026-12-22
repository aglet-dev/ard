//! What the shims need from Windows. The files of a shim directory for Git Bash
//! are in git_bash_shim.sh; this serves programs that start `cat.exe` directly.

use std::ffi::{OsStr, OsString, c_void};
use std::fs::{self, OpenOptions};
use std::io::{self, IsTerminal, PipeReader};
use std::mem::size_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};

use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
use windows_sys::Win32::Foundation::{
    CloseHandle, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_INFO, FILE_STANDARD_INFO,
    FILE_TYPE_DISK, FILE_TYPE_PIPE, FileIdInfo, FileStandardInfo, GetFileInformationByHandle,
    GetFileInformationByHandleEx, GetFileType, GetFinalPathNameByHandleW,
};
use windows_sys::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetConsoleCtrlHandler,
};
use windows_sys::Win32::System::Environment::GetCommandLineW;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, GetCurrentProcess, GetExitCodeProcess, INFINITE, PROCESS_BASIC_INFORMATION,
    PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW, TerminateProcess, WaitForSingleObject,
};

use super::stdout_id::Identity;

fn stream(number: i32) -> Option<HANDLE> {
    let name = match number {
        0 => STD_INPUT_HANDLE,
        1 => STD_OUTPUT_HANDLE,
        _ => STD_ERROR_HANDLE,
    };
    // SAFETY: only looks the handle up.
    let handle = unsafe { GetStdHandle(name) };
    (!handle.is_null() && handle != INVALID_HANDLE_VALUE).then_some(handle)
}

/// Identity of a file or a pipe. Pipes are numbered by the system in the order
/// of their creation. Consoles and `NUL` have no identity.
fn identity(handle: HANDLE) -> Option<Identity> {
    // SAFETY: the handle is open, and the structures have the sizes given.
    unsafe {
        match GetFileType(handle) {
            FILE_TYPE_DISK => {
                let mut info: FILE_ID_INFO = std::mem::zeroed();
                let size = size_of::<FILE_ID_INFO>() as u32;
                let found =
                    GetFileInformationByHandleEx(handle, FileIdInfo, (&raw mut info).cast(), size);
                if found != 0 {
                    return Some(Identity {
                        volume: info.VolumeSerialNumber,
                        file: u128::from_le_bytes(info.FileId.Identifier),
                    });
                }
            }
            FILE_TYPE_PIPE => {}
            _ => return None,
        }
        let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        if GetFileInformationByHandle(handle, &mut info) == 0 {
            return None;
        }
        let file = u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow);
        (file != 0).then_some(Identity {
            volume: info.dwVolumeSerialNumber.into(),
            file: file.into(),
        })
    }
}

/// Identity of standard stream 0, 1 or 2.
pub fn stream_identity(number: i32) -> Option<Identity> {
    stream(number).and_then(identity)
}

pub fn file_identity(path: &Path) -> Option<Identity> {
    const SHARE_ALL: u32 = 7;
    let file = OpenOptions::new()
        .access_mode(0)
        .share_mode(SHARE_ALL)
        // Needed for directories.
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .ok()?;
    identity(file.as_raw_handle())
}

pub fn stdout_is_a_file() -> bool {
    // SAFETY: the handle is open.
    stream(1).is_some_and(|handle| unsafe { GetFileType(handle) } == FILE_TYPE_DISK)
}

/// Whether standard output is a file that no directory lists any more.
pub fn stdout_is_deleted() -> bool {
    stream(1).is_some_and(|handle| {
        // SAFETY: the handle is open, and the structure has the size given.
        unsafe {
            let mut info: FILE_STANDARD_INFO = std::mem::zeroed();
            let size = size_of::<FILE_STANDARD_INFO>() as u32;
            let info_pointer = (&raw mut info).cast();
            GetFileInformationByHandleEx(handle, FileStandardInfo, info_pointer, size) != 0
                && info.DeletePending
        }
    })
}

pub fn stdout_is_a_terminal() -> bool {
    io::stdout().is_terminal()
}

/// Path of the file that is standard output.
pub fn stdout_path() -> Option<PathBuf> {
    let handle = stream(1)?;
    let mut buffer = vec![0u16; 32 * 1024];
    // SAFETY: the buffer has the length given.
    let length =
        unsafe { GetFinalPathNameByHandleW(handle, buffer.as_mut_ptr(), buffer.len() as u32, 0) };
    let path = buffer
        .get(..length as usize)
        .filter(|path| !path.is_empty())?;
    Some(OsString::from_wide(path).into())
}

/// Identities are not reused here, so it does not matter.
pub fn is_running(_process: u32) -> bool {
    true
}

/// A program cannot replace its process: its successor is a child.
pub fn was_replaced_by_this(process: u32) -> bool {
    is_parent(process)
}

pub fn is_parent(process: u32) -> bool {
    // SAFETY: the structure has the size given.
    unsafe {
        let mut info: PROCESS_BASIC_INFORMATION = std::mem::zeroed();
        let size = size_of::<PROCESS_BASIC_INFORMATION>() as u32;
        let info_pointer = (&raw mut info).cast();
        let status = NtQueryInformationProcess(
            GetCurrentProcess(),
            ProcessBasicInformation,
            info_pointer,
            size,
            null_mut(),
        );
        status == 0 && info.InheritedFromUniqueProcessId == process as usize
    }
}

pub fn is_runnable(path: &Path) -> bool {
    path.is_file()
}

pub fn file_name(command: &str) -> OsString {
    format!("{command}.exe").into()
}

/// Git for Windows brings these commands, but leaves them off `PATH`.
pub fn other_locations(_command: &str) -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let from_git = std::env::split_paths(&path)
        .filter(|directory| directory.join("git.exe").is_file())
        // git.exe is in cmd, bin or mingw64\bin.
        .flat_map(|directory| {
            let parents = directory.ancestors().skip(1).take(2);
            parents.map(Path::to_path_buf).collect::<Vec<_>>()
        });
    let usual = [("ProgramFiles", "Git"), ("LOCALAPPDATA", r"Programs\Git")];
    let usual = usual
        .into_iter()
        .filter_map(|(variable, path)| Some(Path::new(&std::env::var_os(variable)?).join(path)));
    from_git
        .chain(usual)
        .map(|root| root.join(r"usr\bin"))
        .filter(|directory| directory.is_dir())
        .collect()
}

/// Makes the program available under another path. Links to files need a
/// privilege here, hard links do not, but they cannot cross volumes.
pub fn link_program(program: &Path, link: &Path) -> io::Result<()> {
    fs::hard_link(program, link).or_else(|_| fs::copy(program, link).map(|_| ()))
}

/// Runs `program` as this process was started, and ends with its exit code.
/// Returns only if it cannot be started. `args` are those of this process.
pub fn hand_over(program: &Path, _args: &[OsString]) -> io::Error {
    let handles = [stream(0), stream(1), stream(2)];
    match create(program, handles) {
        Ok(mut running) => finish(running.wait()),
        Err(error) => error,
    }
}

/// Runs a command that is looked up on `PATH`, and ends with its exit code.
pub fn hand_over_by_name(command: &[OsString]) -> io::Error {
    let path = std::env::var_os("PATH").unwrap_or_default();
    // Without its own PATH, the directory of this program would come first.
    let mut child = Command::new(&command[0]);
    child.env("PATH", path);
    for arg in &command[1..] {
        if needs_quotes(arg) {
            child.raw_arg(quoted(arg));
        } else {
            child.arg(arg);
        }
    }
    let child = child.spawn();
    match child {
        Ok(child) => finish(Running::new(child.as_raw_handle()).wait()),
        Err(error) => error,
    }
}

/// Programs of Git Bash give more characters a meaning outside of quotes than
/// the standard library quotes for: `'`, `*` and line breaks among others.
fn needs_quotes(arg: &OsStr) -> bool {
    let is_plain = |unit: u16| {
        let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-_./\\:=+,".contains(&byte);
        u8::try_from(unit).is_ok_and(is_plain)
    };
    !arg.encode_wide().all(is_plain)
}

/// The argument in double quotes, as every program that uses the C library of
/// Microsoft reads it: backslashes count only before a quote.
fn quoted(arg: &OsStr) -> OsString {
    const QUOTE: u16 = b'"' as u16;
    const BACKSLASH: u16 = b'\\' as u16;
    let mut quoted = vec![QUOTE];
    let mut backslashes = 0;
    for unit in arg.encode_wide() {
        if unit == QUOTE {
            quoted.extend(std::iter::repeat_n(BACKSLASH, backslashes + 1));
        }
        backslashes = if unit == BACKSLASH {
            backslashes + 1
        } else {
            0
        };
        quoted.push(unit);
    }
    quoted.extend(std::iter::repeat_n(BACKSLASH, backslashes));
    quoted.push(QUOTE);
    OsString::from_wide(&quoted)
}

fn finish(code: io::Result<i32>) -> io::Error {
    match code {
        Ok(code) => std::process::exit(code),
        Err(error) => error,
    }
}

/// A system command that this process waits for.
pub struct Running {
    process: HANDLE,
}

/// Starts `program` with its output in a pipe, and also its error output if
/// `with_stderr` is set. One pipe keeps the two in order. `args` are those of
/// this process.
pub fn start(
    program: &Path,
    _args: &[OsString],
    with_stderr: bool,
) -> io::Result<(Running, PipeReader)> {
    let (reader, writer) = io::pipe()?;
    let output = Some(writer.as_raw_handle());
    let errors = if with_stderr { output } else { stream(2) };
    let running = create(program, [stream(0), output, errors])?;
    Ok((running, reader))
}

/// Starts `program` with the command line of this process, to the character:
/// every program splits it in its own way, and the first word is the name that
/// error messages show.
fn create(program: &Path, streams: [Option<HANDLE>; 3]) -> io::Result<Running> {
    let program: Vec<u16> = program.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: the pointers are to valid, terminated strings and structures.
    // The command line is copied because CreateProcessW may change it.
    unsafe {
        let line = GetCommandLineW();
        let length = (0..).take_while(|index| *line.add(*index) != 0).count();
        let mut line = std::slice::from_raw_parts(line, length + 1).to_vec();

        for stream in streams.into_iter().flatten() {
            SetHandleInformation(stream, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT);
        }
        let [input, output, errors] = streams.map(|stream| stream.unwrap_or(null_mut()));
        let mut startup: STARTUPINFOW = std::mem::zeroed();
        startup.cb = size_of::<STARTUPINFOW>() as u32;
        startup.dwFlags = STARTF_USESTDHANDLES;
        startup.hStdInput = input;
        startup.hStdOutput = output;
        startup.hStdError = errors;
        let mut created: PROCESS_INFORMATION = std::mem::zeroed();
        let succeeded = CreateProcessW(
            program.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            1,
            0,
            null(),
            null(),
            &startup,
            &mut created,
        );
        if succeeded == 0 {
            return Err(io::Error::last_os_error());
        }
        CloseHandle(created.hThread);
        Ok(Running::new(created.hProcess))
    }
}

impl Running {
    /// Ties the process to this one: whoever ends this one means the command.
    fn new(process: HANDLE) -> Self {
        // SAFETY: the structure has the size given. The job stays open until
        // this process ends, which ends the command too. If a step fails, the
        // command runs all the same.
        unsafe {
            let job = CreateJobObjectW(null(), null());
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let limits: *const c_void = (&raw const limits).cast();
            let size = size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
            SetInformationJobObject(job, JobObjectExtendedLimitInformation, limits, size);
            AssignProcessToJobObject(job, process);
            // The command gets Ctrl-C itself, and decides what to do.
            SetConsoleCtrlHandler(Some(keep_waiting), 1);
        }
        Self { process }
    }

    pub fn stop(&mut self) {
        // SAFETY: the handle is open. The process may have ended by itself.
        unsafe { TerminateProcess(self.process, 1) };
    }

    pub fn wait(&mut self) -> io::Result<i32> {
        let mut code = 0;
        // SAFETY: the handle is open.
        unsafe {
            WaitForSingleObject(self.process, INFINITE);
            if GetExitCodeProcess(self.process, &mut code) == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(code.cast_signed())
    }
}

unsafe extern "system" fn keep_waiting(_event: u32) -> i32 {
    1
}
