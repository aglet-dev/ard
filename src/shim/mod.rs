//! Stand-ins for `sed`, `cat`, `head`, `tail` and `grep`.
//!
//! A shim keeps output within the budget only when it is certain that the
//! output goes straight to the agent. Every other call is handed to the system
//! command unchanged. A missed call costs context; a wrongly changed one
//! corrupts data, so any doubt means handing over.

mod basic;
pub mod fallback;
pub mod grep;
pub mod install;
mod sed;
pub mod stdout_id;

#[cfg(unix)]
#[path = "unix.rs"]
pub mod sys;
#[cfg(windows)]
#[path = "windows.rs"]
pub mod sys;

use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::{Config, OnInvalid, Overrides};
use crate::model::{Error, ErrorCode};
use crate::reader::{self, Selection};

/// Commands that `ard` stands in for.
pub const COMMANDS: [&str; 5] = ["cat", "grep", "head", "sed", "tail"];

/// `head` and `tail` answer at once for a file of any size. Counting its lines
/// takes time, so beyond this size they are left alone.
const MAX_SEEKABLE_BYTES: u64 = 256 * 1024 * 1024;

/// The command this process was started as, if it is one of the shims.
pub fn invoked_as(arg0: &OsStr) -> Option<&'static str> {
    let name = Path::new(arg0).file_name()?.to_str()?;
    #[cfg(windows)]
    let name = &name.to_ascii_lowercase();
    #[cfg(windows)]
    let name = name.strip_suffix(".exe").unwrap_or(name);
    COMMANDS.into_iter().find(|command| *command == name)
}

/// One call of a shim.
pub struct Call {
    pub name: &'static str,
    /// The arguments after the command name.
    pub args: Vec<OsString>,
    /// The same arguments as this process can open them. They differ only
    /// under Git Bash, whose paths look like `/c/dir`.
    pub paths: Vec<OsString>,
}

impl Call {
    pub fn new(name: &'static str, args: Vec<OsString>) -> Self {
        let paths = args.clone();
        Self { name, args, paths }
    }
}

/// What to do with a call.
#[derive(Debug)]
pub enum Decision {
    HandOver,
    /// Print this instead of what the command would print.
    Print(String),
    /// Report a binary file, which would only fill the context.
    Refuse(Error),
    /// Run the system's grep and limit its output.
    LimitGrep(grep::Handling, Config),
}

/// A call that a shim knows how to answer: the file, as an index into the
/// arguments, and its lines.
struct Request {
    file: usize,
    selection: Selection,
}

pub fn decide(call: &Call) -> Decision {
    let env = |name: &str| std::env::var_os(name);
    let overrides = Overrides {
        // The commands print what is in the file.
        raw: true,
        ..Overrides::default()
    };
    let Ok(config) = Config::resolve(&overrides, OnInvalid::UseDefault, env) else {
        return Decision::HandOver;
    };
    if config.passthrough || !stdout_id::is_entry_stdout() {
        return Decision::HandOver;
    }
    if call.name == "grep" {
        return match grep::handling(call) {
            Some(handling) => Decision::LimitGrep(handling, config),
            None => Decision::HandOver,
        };
    }
    let request = match call.name {
        "sed" => sed::request(&call.args),
        name => basic::request(name, &call.args),
    };
    match request {
        Some(request) => answer(call, &request, &config),
        None => Decision::HandOver,
    }
}

fn answer(call: &Call, request: &Request, config: &Config) -> Decision {
    let path = Path::new(&call.paths[request.file]);
    if !can_be_read_here(call.name, path) {
        return Decision::HandOver;
    }
    let Some(for_hints) = absolute(path) else {
        return Decision::HandOver;
    };
    match reader::read(path, request.selection, config) {
        Ok(reading) => Decision::Print(reading.to_text(&for_hints, &Overrides::default())),
        Err(error) if error.code == ErrorCode::Binary => Decision::Refuse(error),
        // The system command reports a missing or unreadable file, and prints
        // nothing for lines past the end.
        Err(_) => Decision::HandOver,
    }
}

fn can_be_read_here(command: &str, path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    let seeks = matches!(command, "head" | "tail");
    metadata.is_file()
        // Files under /proc claim to be empty. Some of them depend on who
        // reads them, or can be read only once.
        && metadata.len() > 0
        && !(seeks && metadata.len() > MAX_SEEKABLE_BYTES)
        // cat refuses to copy a file to itself.
        && sys::file_identity(path) != stdout_id::of_stdout()
}

/// The next command may run in another directory: `cd src && cat a.rs` leaves
/// the agent's own directory as it was.
fn absolute(path: &Path) -> Option<PathBuf> {
    let path = std::path::absolute(path).ok()?;
    if cfg!(windows) {
        // Git Bash, PowerShell and cmd all take forward slashes.
        return Some(path.to_str()?.replace('\\', "/").into());
    }
    Some(path)
}

/// Parses a count or a line number as every version of the commands does.
/// Signs and suffixes change the meaning, so they are not accepted.
fn number(arg: &str) -> Option<usize> {
    if !arg.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    arg.parse().ok().filter(|number| *number > 0)
}

/// Whether the argument can only be a file name, not an option or `-`.
fn is_file_operand(arg: &OsStr) -> bool {
    !arg.is_empty() && !arg.as_encoded_bytes().starts_with(b"-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shim_is_recognized_by_its_file_name() {
        for (arg0, expected) in [
            ("cat", Some("cat")),
            ("/opt/shims/grep", Some("grep")),
            ("./sed", Some("sed")),
            ("ard", None),
            ("cat2", None),
            ("", None),
            ("/", None),
        ] {
            assert_eq!(invoked_as(OsStr::new(arg0)), expected, "{arg0}");
        }
        #[cfg(windows)]
        assert_eq!(invoked_as(OsStr::new(r"C:\x\CAT.EXE")), Some("cat"));
    }
}
