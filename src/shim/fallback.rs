//! Finds the system command that a shim stands in for, and hands over to it.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};

use super::sys;

/// Set when a shim starts what it takes for the system command. If that is a
/// copy of `ard` after all, it learns from this which directories hold shims,
/// and searches the others. The list only grows, so the search ends.
const TRAIL: &str = "ARD_FALLBACK";

const NOT_FOUND: i32 = 127;
const NOT_RUNNABLE: i32 = 126;

/// How the command is started, and so how a second shim recognizes its trail.
/// A trail that merely reached it through the environment, as when sed runs a
/// shell, is not its own.
#[derive(Clone, Copy)]
pub enum Start {
    HandOver,
    Child,
}

/// Runs the system command in place of this process. Returns a message and an
/// exit code if there is none.
pub fn hand_over(name: &str, args: &[OsString]) -> (String, i32) {
    let mut failure = None;
    for program in candidates(name) {
        leave_trail(name, &program, Start::HandOver);
        let error = sys::hand_over(&program, args);
        failure.get_or_insert((program, error));
    }
    match failure {
        Some((program, error)) => (
            format!("cannot run '{}': {error}", program.display()),
            NOT_RUNNABLE,
        ),
        None => (not_found(name), NOT_FOUND),
    }
}

fn not_found(name: &str) -> String {
    let place = if cfg!(windows) {
        "PATH or in Git for Windows"
    } else {
        "PATH"
    };
    format!("the system's '{name}' was not found on {place}")
}

/// The system command, to be started as a child process.
pub fn find(name: &str) -> io::Result<PathBuf> {
    let program = candidates(name).into_iter().next();
    let program = program.ok_or_else(|| io::Error::other(not_found(name)))?;
    leave_trail(name, &program, Start::Child);
    Ok(program)
}

fn candidates(name: &str) -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut directories: Vec<PathBuf> = std::env::split_paths(&path).collect();
    let tried = already_tried(name);
    directories.retain(|directory| !tried.contains(directory));
    directories.extend(sys::other_locations(name));

    let own = std::env::current_exe().ok();
    let own = own.and_then(|path| sys::file_identity(&path));
    let shims = std::env::var_os("ARD_SHIM_DIR");
    let shims = shims.and_then(|path| sys::file_identity(Path::new(&path)));
    let file_name = sys::file_name(name);
    let is_other = |found: Option<_>, avoided: &Option<_>| found.is_none() || found != *avoided;
    directories
        .iter()
        .map(|directory| (directory, directory.join(&file_name)))
        .filter(|(_, program)| sys::is_runnable(program))
        .filter(|(directory, program)| {
            is_other(sys::file_identity(program), &own)
                && is_other(sys::file_identity(directory), &shims)
        })
        .map(|(_, program)| program)
        .collect()
}

fn leave_trail(name: &str, program: &Path, start: Start) {
    let mut trail = OsString::from(format!("{name}:{}:", std::process::id()));
    trail.push(match start {
        Start::HandOver => "same:",
        Start::Child => "child:",
    });
    let mut tried = already_tried(name);
    tried.extend(program.parent().map(Path::to_path_buf));
    // They come from PATH, so they can be joined like it.
    trail.push(std::env::join_paths(tried).unwrap_or_default());
    // SAFETY: the shim has only this thread.
    unsafe { std::env::set_var(TRAIL, trail) };
}

/// The directories where shims before this one found a shim.
fn already_tried(name: &str) -> Vec<PathBuf> {
    let trail = std::env::var_os(TRAIL).unwrap_or_default();
    let Some((process, start, directories)) = parse_trail(name, &trail) else {
        return Vec::new();
    };
    let is_own = match start {
        Start::HandOver => sys::was_replaced_by_this(process),
        Start::Child => sys::is_parent(process),
    };
    if is_own { directories } else { Vec::new() }
}

fn parse_trail(name: &str, trail: &OsStr) -> Option<(u32, Start, Vec<PathBuf>)> {
    // The directories come last because `:` separates them too.
    let mut rest = trail.to_owned();
    let mut field = || {
        let bytes = rest.as_encoded_bytes();
        let end = bytes.iter().position(|byte| *byte == b':')?;
        let field = std::str::from_utf8(&bytes[..end]).ok()?.to_owned();
        // SAFETY: the text is split after an ASCII character.
        rest = unsafe { OsStr::from_encoded_bytes_unchecked(&bytes[end + 1..]) }.to_owned();
        Some(field)
    };
    if field()? != name {
        return None;
    }
    let process = field()?.parse().ok()?;
    let start = match field()?.as_str() {
        "same" => Start::HandOver,
        "child" => Start::Child,
        _ => return None,
    };
    Some((process, start, std::env::split_paths(&rest).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trail_is_read_back() {
        let expected = [PathBuf::from("/a b"), PathBuf::from("/c")];
        let directories = std::env::join_paths(&expected).unwrap();
        let trail = format!("cat:12:same:{}", directories.display());
        let (process, start, directories) = parse_trail("cat", trail.as_ref()).unwrap();
        assert_eq!((process, &directories[..]), (12, &expected[..]));
        assert!(matches!(start, Start::HandOver));
        for other in [
            "",
            "cat",
            "cat:",
            "cat:x:same:/a",
            "cat:12:/a",
            "sed:12:same:/a",
        ] {
            assert!(parse_trail("cat", OsStr::new(other)).is_none(), "{other}");
        }
    }
}
