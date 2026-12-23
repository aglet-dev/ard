//! Creates the directory of shims, and the environment that puts it to use.

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::{COMMANDS, stdout_id, sys};
use crate::config::Overrides;
use crate::model::{Error, ErrorCode};

const BASH_ENV: &str = include_str!("bash_env.sh");
#[cfg(windows)]
const GIT_BASH_SHIM: &str = include_str!("git_bash_shim.sh");
/// What tells a file that `ard` wrote from one that it must not touch.
const TEXT_MARK: &str = "# Created by 'ard shims'.";

/// Names the version inside the program itself, so that a copy can be
/// recognized without running it.
#[used]
static VERSION_MARK: [u8; MARK.len()] = {
    let mut bytes = [0; MARK.len()];
    let mut index = 0;
    while index < bytes.len() {
        bytes[index] = MARK.as_bytes()[index];
        index += 1;
    }
    bytes
};
const MARK: &str = concat!("\0ard-program-version=", env!("CARGO_PKG_VERSION"), "\0");
const MARK_START: usize = "\0ard-program-version=".len();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Content {
    /// The program: a link to it, or a copy where that is not possible.
    Program,
    Text(&'static str),
}

/// Every file of a shim directory.
fn entries() -> Vec<(OsString, Content)> {
    // `ard` itself is among them, so that the commands `ard` suggests can be
    // run wherever the shims are found.
    let programs = COMMANDS.into_iter().chain(["ard"]);
    let mut entries: Vec<_> = programs
        .map(|name| (sys::file_name(name), Content::Program))
        .collect();
    #[cfg(windows)]
    entries.extend(COMMANDS.map(|name| (name.into(), Content::Text(GIT_BASH_SHIM))));
    entries.push(("bash_env.sh".into(), Content::Text(BASH_ENV)));
    entries
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Missing,
    Current,
    /// Written by another version of `ard`.
    Outdated,
    /// Something that `ard` did not write.
    Foreign,
}

fn state(path: &Path, content: Content) -> io::Result<State> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(State::Missing),
        Err(error) => return Err(error),
    };
    if metadata.is_symlink() && !path.exists() {
        // A link to a program that was removed. Its name is all there is.
        let target = fs::read_link(path)?;
        let was_ard = target.file_name() == Some(&sys::file_name("ard"));
        let is_ours = content == Content::Program && was_ard;
        return Ok(if is_ours {
            State::Outdated
        } else {
            State::Foreign
        });
    }
    if !path.is_file() {
        return Ok(State::Foreign);
    }
    if content == Content::Program {
        let own = sys::file_identity(&env::current_exe()?);
        if own.is_some() && sys::file_identity(path) == own {
            return Ok(State::Current);
        }
    }
    let found = fs::read(path)?;
    Ok(match content {
        Content::Program => match version_in(&found) {
            Some(version) if version == env!("CARGO_PKG_VERSION").as_bytes() => State::Current,
            Some(_) => State::Outdated,
            None => State::Foreign,
        },
        Content::Text(text) if found == text.as_bytes() => State::Current,
        Content::Text(_) if is_marked_text(&found) => State::Outdated,
        Content::Text(_) => State::Foreign,
    })
}

fn is_marked_text(text: &[u8]) -> bool {
    let mut lines = text.split(|byte| *byte == b'\n').take(2);
    lines.any(|line| line.starts_with(TEXT_MARK.as_bytes()))
}

fn is_our_script(path: &Path) -> bool {
    fs::read(path).is_ok_and(|text| is_marked_text(&text))
}

fn version_in(program: &[u8]) -> Option<&[u8]> {
    // Taken from the static itself, so that it stays in the program.
    let mark = std::hint::black_box(&VERSION_MARK);
    let mark = &mark[..MARK_START];
    let mut rest = program;
    loop {
        let at = rest.windows(mark.len()).position(|window| window == mark)?;
        rest = &rest[at + mark.len()..];
        let end = rest.iter().take(64).position(|byte| *byte == 0);
        // The searched-for text alone may occur as well.
        if let Some(end) = end.filter(|end| *end > 0) {
            return Some(&rest[..end]);
        }
    }
}

/// The `data` object of `ard shims --json`.
#[derive(Debug, Serialize)]
pub struct Report {
    pub dir: String,
    pub version: &'static str,
    pub files: Vec<FileReport>,
}

#[derive(Debug, Serialize)]
pub struct FileReport {
    pub name: String,
    pub state: State,
}

impl Report {
    fn named(&self, state: impl Fn(State) -> bool) -> Vec<&str> {
        let files = self.files.iter().filter(|file| state(file.state));
        files.map(|file| file.name.as_str()).collect()
    }
}

/// Looks at the directory without changing it.
fn inspect(dir: &Path) -> Result<Report, Error> {
    let files = entries().into_iter().map(|(name, content)| {
        let path = dir.join(&name);
        let state = state(&path, content).map_err(|error| cannot("read", &path, &error))?;
        let name = name.to_string_lossy().into_owned();
        Ok(FileReport { name, state })
    });
    Ok(Report {
        dir: dir.to_string_lossy().into_owned(),
        version: env!("CARGO_PKG_VERSION"),
        files: files.collect::<Result<_, Error>>()?,
    })
}

fn cannot(verb: &str, path: &Path, error: &io::Error) -> Error {
    Error::new(
        ErrorCode::Io,
        format!("cannot {verb} '{}': {error}", path.display()),
    )
}

fn usage(message: String) -> Error {
    Error::new(ErrorCode::Usage, message)
}

/// An absolute path that `PATH` can hold.
fn shim_dir(dir: &Path) -> Result<PathBuf, Error> {
    let dir = std::path::absolute(dir).map_err(|error| cannot("use", dir, &error))?;
    if env::join_paths([&dir]).is_err() {
        return Err(usage(format!(
            "'{}' cannot be a part of PATH; choose another directory",
            dir.display()
        )));
    }
    Ok(dir)
}

/// Creates or updates the shims. Changes nothing if a file is in the way.
pub fn install(dir: &Path) -> Result<Report, Error> {
    let dir = shim_dir(dir)?;
    let report = inspect(&dir)?;
    let foreign = report.named(|state| state == State::Foreign);
    if !foreign.is_empty() {
        return Err(Error::new(
            ErrorCode::Io,
            format!(
                "'{}' holds files that ard did not create: {}; nothing was changed",
                dir.display(),
                foreign.join(", ")
            ),
        ));
    }
    fs::create_dir_all(&dir).map_err(|error| cannot("create", &dir, &error))?;
    let program = own_path(&dir).map_err(|error| cannot("find", Path::new("ard"), &error))?;
    for ((name, content), file) in entries().into_iter().zip(&report.files) {
        if file.state != State::Current {
            let path = dir.join(name);
            place(&path, content, &program).map_err(|error| cannot("write", &path, &error))?;
        }
    }
    inspect(&dir)
}

/// Creates the file beside its place and moves it there, so that a command
/// that runs meanwhile finds either the old or the new one.
fn place(path: &Path, content: Content, program: &Path) -> io::Result<()> {
    let mut new = path.as_os_str().to_owned();
    new.push(format!(".{}.new", std::process::id()));
    let new = PathBuf::from(new);
    let result = match content {
        Content::Program => sys::link_program(program, &new),
        Content::Text(text) => fs::write(&new, text),
    };
    let result = result.and_then(|()| fs::rename(&new, path));
    if result.is_err() {
        let _ = fs::remove_file(&new);
    }
    result
}

/// Path of this program for links to point to. Package managers replace the
/// file behind a stable link, so the path by which it was called is better
/// than the file that it resolves to. The shims themselves are no such path.
fn own_path(shims: &Path) -> io::Result<PathBuf> {
    let own = env::current_exe()?;
    let identity = sys::file_identity(&own);
    let arg0 = PathBuf::from(env::args_os().next().unwrap_or_default());
    let called = if arg0.components().count() > 1 {
        vec![std::path::absolute(arg0)?]
    } else {
        let path = env::var_os("PATH").unwrap_or_default();
        let name = sys::file_name("ard");
        env::split_paths(&path).map(|dir| dir.join(&name)).collect()
    };
    let shims = sys::file_identity(shims);
    let stable = called.into_iter().find(|path| {
        let dir = path.parent().and_then(sys::file_identity);
        path.is_absolute() && sys::file_identity(path) == identity && dir != shims
    });
    match stable {
        Some(path) => Ok(path),
        // On macOS, this is one of the shims if it was called by one.
        None => fs::canonicalize(own),
    }
}

/// Fails unless every shim is there and written by this version.
pub fn check(dir: &Path) -> Result<Report, Error> {
    let dir = shim_dir(dir)?;
    let report = inspect(&dir)?;
    let stale = report.named(|state| state != State::Current);
    if stale.is_empty() {
        return Ok(report);
    }
    Err(Error::new(
        ErrorCode::Io,
        format!(
            "'{}' is not up to date with ard {}: {}; run 'ard shims' on it again",
            dir.display(),
            report.version,
            stale.join(", ")
        ),
    ))
}

/// Variables that activate the shims of a directory.
pub struct Activation {
    dir: PathBuf,
    variables: Vec<(&'static str, OsString)>,
    /// Whether `PATH` already starts with the directory.
    is_first_on_path: bool,
}

/// `dir` must hold shims, or every command would silently run without them.
pub fn activation(dir: &Path) -> Result<Activation, Error> {
    let dir = shim_dir(dir)?;
    let bash_env = dir.join("bash_env.sh");
    // Runs before every command, so it only looks whether the files are there.
    let mut names = entries().into_iter().map(|(name, _)| name);
    if !names.all(|name| dir.join(name).is_file()) || !is_our_script(&bash_env) {
        return Err(Error::new(
            ErrorCode::Io,
            format!(
                "'{}' does not hold the shims; create them with 'ard shims <DIR>'",
                dir.display()
            ),
        ));
    }
    let mut variables = vec![
        ("ARD_BIN", portable(&dir.join(sys::file_name("ard")))),
        ("ARD_SHIM_DIR", portable(&dir)),
    ];
    if let Some(previous) = env::var_os("BASH_ENV").filter(|value| !value.is_empty()) {
        // One from another shim directory would lead back to itself.
        if !is_our_script(Path::new(&previous)) {
            variables.push(("ARD_NEXT_BASH_ENV", previous));
        }
    }
    variables.push(("BASH_ENV", portable(&bash_env)));
    let path = env::var_os("PATH").unwrap_or_default();
    let is_first_on_path = env::split_paths(&path).next().as_ref() == Some(&dir);
    Ok(Activation {
        dir,
        variables,
        is_first_on_path,
    })
}

/// Git Bash takes a backslash for an escape.
fn portable(path: &Path) -> OsString {
    match path.to_str() {
        Some(text) if cfg!(windows) => text.replace('\\', "/").into(),
        _ => path.into(),
    }
}

impl Activation {
    /// Commands for sh, bash or zsh to evaluate.
    pub fn to_shell(&self) -> Vec<u8> {
        let mut script = Vec::new();
        for (name, value) in &self.variables {
            script.extend(format!("export {name}=").bytes());
            script.extend(quoted(value));
            script.push(b'\n');
        }
        if !self.is_first_on_path {
            script.extend(b"export PATH=");
            script.extend(quoted(&for_shell_path(&self.dir)));
            script.extend(b":\"$PATH\"\n");
        }
        script
    }

    pub fn to_json(&self) -> serde_json::Value {
        let text = |value: &OsStr| value.to_string_lossy().into_owned();
        let pairs = self.variables.iter();
        let pairs = pairs.map(|(name, value)| ((*name).to_owned(), text(value).into()));
        serde_json::json!({
            "variables": pairs.collect::<serde_json::Map<_, _>>(),
            "path_prefix": text(self.dir.as_os_str()),
        })
    }

    /// Changes the environment of this process, and records its output as the
    /// one to protect, unless an outer entry point has recorded its own.
    fn apply(&self) {
        let set = |name: &str, value: &OsStr| {
            // SAFETY: the process has only this thread.
            unsafe { env::set_var(name, value) };
        };
        for (name, value) in &self.variables {
            set(name, value);
        }
        if !self.is_first_on_path {
            let path = env::var_os("PATH").unwrap_or_default();
            let mut directories = vec![self.dir.clone()];
            if !path.is_empty() {
                directories.extend(env::split_paths(&path));
            }
            if let Ok(path) = env::join_paths(directories) {
                set("PATH", &path);
            }
        }
        let is_recorded = env::var_os(stdout_id::VARIABLE).is_some_and(|value| !value.is_empty());
        if !is_recorded && let Some(stdout) = stdout_id::of_stdout() {
            let record = stdout_id::record(stdout, std::process::id());
            set(stdout_id::VARIABLE, record.as_ref());
        }
    }
}

/// Quotes for any POSIX shell.
fn quoted(value: &OsStr) -> Vec<u8> {
    let mut text = vec![b'\''];
    for byte in value.as_encoded_bytes() {
        match byte {
            b'\'' => text.extend(br"'\''"),
            byte => text.push(*byte),
        }
    }
    text.push(b'\'');
    text
}

/// `C:\dir` as Git Bash writes it in `PATH`, where `:` separates entries.
fn for_shell_path(dir: &Path) -> OsString {
    let path = portable(dir);
    if cfg!(windows)
        && let Some((drive, rest)) = path.to_str().and_then(|path| path.split_once(':'))
    {
        return format!("/{drive}{rest}").into();
    }
    path
}

/// The shims for `ard exec`: the given ones, those of the environment, or the
/// ones in the directory that the documentation suggests.
fn dir_for_exec(given: Option<&Path>) -> Result<PathBuf, Error> {
    if let Some(dir) = given {
        return Ok(dir.into());
    }
    if let Some(dir) = env::var_os("ARD_SHIM_DIR").filter(|dir| !dir.is_empty()) {
        return Ok(dir.into());
    }
    let home = env::home_dir().filter(|home| !home.as_os_str().is_empty());
    let home =
        home.ok_or_else(|| usage("no home directory; name the shims with --shims".into()))?;
    Ok(home.join(".ard").join("shims"))
}

/// Runs a command with the shims active, in place of this process. Limits given
/// as options apply to the shims. Returns a message and an exit code if that
/// fails.
pub fn exec(shims: Option<&Path>, limits: &Overrides, command: &[OsString]) -> (Error, i32) {
    let activation = dir_for_exec(shims).and_then(|dir| activation(&dir));
    let activation = match activation {
        Ok(activation) => activation,
        Err(error) => return (error, 2),
    };
    activation.apply();
    let limits = [
        ("ARD_MAX_CHARS", limits.max_chars),
        ("ARD_MAX_LINE_LEN", limits.max_line_len),
    ];
    for (name, limit) in limits {
        if let Some(limit) = limit {
            // SAFETY: the process has only this thread.
            unsafe { env::set_var(name, limit.to_string()) };
        }
    }
    let error = sys::hand_over_by_name(command);
    let code = match error.kind() {
        io::ErrorKind::NotFound => 127,
        _ => 126,
    };
    (cannot("run", Path::new(&command[0]), &error), code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_tells_its_version() {
        let own = fs::read(env::current_exe().unwrap()).unwrap();
        assert_eq!(version_in(&own), Some(env!("CARGO_PKG_VERSION").as_bytes()));
        // Put together here, because this program would find them in itself.
        let mark = String::from_utf8_lossy(&VERSION_MARK[..MARK_START]);
        let other = format!("..{mark}{mark}0.9.1\0..");
        assert_eq!(version_in(other.as_bytes()), Some(&b"0.9.1"[..]));
        assert_eq!(version_in(format!("{}1\0", &mark[1..]).as_bytes()), None);
        assert_eq!(version_in(b""), None);
    }

    #[test]
    fn quoting_survives_single_quotes() {
        assert_eq!(quoted(OsStr::new("a'b $c")), br"'a'\''b $c'");
    }
}
