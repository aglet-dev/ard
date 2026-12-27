//! Short names for directories: `@web/src/a.rs`, or `ard @web diff`.
//!
//! They belong to a session, so that agents in other ones do not see them. If
//! `ash` is installed, which has the same names for the same sessions, it keeps
//! them, and what was bound with one of the two is known to both. Otherwise they
//! are in a small file for each session.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::elsewhere::called_in;
use crate::history::version::colon_after_revision;
use crate::model::{Error, ErrorCode};
use crate::reader::on_one_line;

/// Names that nobody has used for so long are forgotten.
const KEPT: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// Stands for every directory in `ash`.
const RESERVED: &str = "all";

type Dirs = BTreeMap<String, PathBuf>;

/// A directory with its name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Bound {
    pub name: String,
    pub dir: PathBuf,
    /// Whether `ash` knows the name, too.
    pub in_ash: bool,
}

/// Whether this can be a name. It is the rule of `ash`.
pub fn is_name(text: &str) -> bool {
    let is_first = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    text.starts_with(is_first)
        && text.chars().all(|c| is_first(c) || c == '_' || c == '-')
        && text.contains(|c: char| c.is_ascii_lowercase())
        && text != RESERVED
}

/// Splits `@web/src/a.rs` into the name and what follows it.
fn split(arg: &OsStr) -> Option<(&str, &OsStr)> {
    let bytes = arg.as_encoded_bytes().strip_prefix(b"@")?;
    let is_separator = |byte: &u8| *byte == b'/' || (cfg!(windows) && *byte == b'\\');
    let end = bytes.iter().position(is_separator).unwrap_or(bytes.len());
    let name = std::str::from_utf8(&bytes[..end]).ok()?;
    // SAFETY: the text is split at an ASCII character.
    let rest = unsafe { OsStr::from_encoded_bytes_unchecked(&bytes[end..]) };
    is_name(name).then_some((name, rest))
}

/// The name in an argument that is nothing else, as in `@web`.
pub fn alone(arg: &OsStr) -> Option<&str> {
    let (name, rest) = split(arg)?;
    rest.is_empty().then_some(name)
}

/// Puts the directory in the place of its name, in `@web/src/a.rs` and in
/// `HEAD:@web/src/a.rs`. Everything else stays as it is, and so does a name that
/// is not bound: `@types` can be a directory, and in git a branch.
pub fn expand(arg: &OsStr) -> Result<OsString, Error> {
    let bytes = arg.as_encoded_bytes();
    let (revision, path) = match bytes.first() {
        Some(b'@') if split(arg).is_some() => ("".as_ref(), arg),
        // Only then is there something to split.
        _ if bytes.windows(2).any(|pair| pair == b":@") => {
            let Some(colon) = colon_after_revision(bytes) else {
                return Ok(arg.to_owned());
            };
            let (revision, path) = bytes.split_at(colon + 1);
            // SAFETY: the text is split after an ASCII character.
            let part = |bytes| unsafe { OsStr::from_encoded_bytes_unchecked(bytes) };
            (part(revision), part(path))
        }
        _ => return Ok(arg.to_owned()),
    };
    let Some((name, rest)) = split(path) else {
        return Ok(arg.to_owned());
    };
    let Some(bound) = Names::of_session()?.find(name)? else {
        return Ok(arg.to_owned());
    };
    if revision.is_empty() && is_beside(name) {
        return Err(usage(format!(
            "'@{name}' is a name for '{}', and there is something called that here, too; write \
             './@{name}' for the latter",
            shown(&bound.dir)
        )));
    }
    let mut whole = revision.to_owned();
    whole.push(bound.dir);
    whole.push(rest);
    Ok(whole)
}

/// The same for a path that has to exist, so the name is a mistake if nothing
/// has it.
pub fn expand_path(arg: &OsStr) -> Result<OsString, Error> {
    let whole = expand(arg)?;
    match split(&whole) {
        Some((name, _)) if !is_beside(name) => Err(Names::of_session()?.unknown(name)),
        _ => Ok(whole),
    }
}

/// Whether the current directory has something called `@name`.
pub fn is_beside(name: &str) -> bool {
    Path::new(&format!("@{name}")).symlink_metadata().is_ok()
}

/// The directory of a name.
pub fn directory(name: &str) -> Result<PathBuf, Error> {
    let names = Names::of_session()?;
    let found = names.find(name)?.ok_or_else(|| names.unknown(name))?;
    Ok(found.dir)
}

/// Gives a directory a name. One that is taken stays, unless `force` is set.
pub fn bind(name: &str, dir: &Path, force: bool) -> Result<Bound, Error> {
    let name = checked(name)?;
    let whole = whole_path(dir).map_err(|error| {
        let dir = dir.display();
        failure(format!("cannot give '{dir}' a name: {error}"))
    })?;
    let text = whole.to_str().filter(|text| !text.contains('\n'));
    let Some(text) = text else {
        return Err(failure(format!(
            "cannot give '{}' a name: its path is no plain text",
            whole.display()
        )));
    };
    let names = Names::of_session()?;
    let others = [names.own.get(name), names.ash.dirs().get(name)];
    if !force && let Some(other) = others.into_iter().flatten().find(|dir| **dir != whole) {
        return Err(usage(format!(
            "'{name}' is already the name of '{}'; take another one, or add --force to give it \
             to '{text}'",
            shown(other)
        )));
    }
    let in_ash = match &names.ash {
        Ash::Missing => false,
        // It may have variables, too, which stay.
        Ash::Has(dirs) if dirs.get(name) == Some(&whole) => true,
        Ash::Has(_) => {
            let force = force.then_some("--force");
            let args = ["bind"].into_iter().chain(force).chain([name, text]);
            call_ash(&args.collect::<Vec<_>>())?;
            true
        }
    };
    let session = &names.session;
    match in_ash {
        // One of the two is enough, and cannot differ from itself.
        true if names.own.contains_key(name) => session.update(|dirs| drop(dirs.remove(name)))?,
        true => {}
        false => session.update(|dirs| drop(dirs.insert(name.to_owned(), whole.clone())))?,
    }
    Ok(Bound {
        name: name.to_owned(),
        dir: whole,
        in_ash,
    })
}

/// Takes the name of a directory away.
pub fn unbind(name: &str) -> Result<Bound, Error> {
    let name = checked(name)?;
    let names = Names::of_session()?;
    let own = names.own.get(name);
    let in_ash = names.ash.dirs().get(name);
    let Some(dir) = in_ash.or(own).cloned() else {
        return Err(names.unknown(name));
    };
    if in_ash.is_some() {
        call_ash(&["unbind", name])?;
    }
    if own.is_some() {
        names.session.update(|dirs| drop(dirs.remove(name)))?;
    }
    Ok(Bound {
        name: name.to_owned(),
        dir,
        in_ash: in_ash.is_some(),
    })
}

/// All names of the session.
pub fn all() -> Result<Vec<Bound>, Error> {
    let names = Names::of_session()?;
    let mut all: Vec<Bound> = Vec::new();
    for (dirs, in_ash) in [(names.ash.dirs(), true), (&names.own, false)] {
        for (name, dir) in dirs {
            // Two for the same name are both of interest.
            if !all.iter().any(|one| one.name == *name && one.dir == *dir) {
                all.push(Bound {
                    name: name.clone(),
                    dir: dir.clone(),
                    in_ash,
                });
            }
        }
    }
    all.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(all)
}

/// `@web` is how the name is used, so it may be given like that.
fn checked(name: &str) -> Result<&str, Error> {
    let name = name.strip_prefix('@').unwrap_or(name);
    if is_name(name) {
        return Ok(name);
    }
    Err(usage(match name {
        RESERVED => format!("'{name}' stands for all directories in ash; take another name"),
        _ => format!(
            "'{}' cannot be a name; it takes lowercase letters, digits, '-' and '_', and at \
             least one letter",
            on_one_line(name)
        ),
    }))
}

struct Names {
    session: Session,
    own: Dirs,
    ash: Ash,
}

impl Names {
    fn of_session() -> Result<Self, Error> {
        let session = Session::of_caller()?;
        Ok(Self {
            own: session.dirs()?,
            ash: Ash::ask(),
            session,
        })
    }

    fn find(&self, name: &str) -> Result<Option<Bound>, Error> {
        let bound = |dir: &PathBuf, in_ash| Bound {
            name: name.to_owned(),
            dir: dir.clone(),
            in_ash,
        };
        let found = match (self.own.get(name), self.ash.dirs().get(name)) {
            // Neither is newer for sure.
            (Some(own), Some(other)) if own != other => {
                return Err(usage(format!(
                    "'{name}' is the name of '{}' in ard and of '{}' in ash; to decide, run \
                     'ard bind --force {name} DIR'",
                    shown(own),
                    shown(other)
                )));
            }
            (_, Some(dir)) => bound(dir, true),
            (Some(dir), None) => {
                self.session.touch();
                bound(dir, false)
            }
            (None, None) => return Ok(None),
        };
        if !found.dir.is_dir() {
            return Err(failure(format!(
                "'{name}' is the name of '{}', which is gone",
                shown(&found.dir)
            )));
        }
        Ok(Some(found))
    }

    fn unknown(&self, name: &str) -> Error {
        let names = self.own.keys().chain(self.ash.dirs().keys());
        let names: BTreeSet<&str> = names.map(String::as_str).collect();
        let names: Vec<&str> = names.into_iter().collect();
        let known = match names.is_empty() {
            true => String::new(),
            false => format!("; there is {}", names.join(", ")),
        };
        failure(format!(
            "no directory has the name '{name}'{known}; to give it to one, run 'ard bind {name} \
             DIR'"
        ))
    }
}

/// What `ash` knows of this session.
enum Ash {
    Missing,
    Has(Dirs),
}

impl Ash {
    fn dirs(&self) -> &Dirs {
        static NONE: Dirs = BTreeMap::new();
        match self {
            Self::Missing => &NONE,
            Self::Has(dirs) => dirs,
        }
    }

    fn ask() -> Self {
        #[derive(Deserialize)]
        struct Answer {
            data: Data,
        }
        #[derive(Deserialize)]
        struct Data {
            slots: Vec<Slot>,
        }
        #[derive(Deserialize)]
        struct Slot {
            name: String,
            dir: PathBuf,
        }
        // Some systems have a shell called `ash`. That one would take the first
        // argument for a script, but not one with dashes.
        let version = run_ash(&["--version"]).unwrap_or_default();
        let version = version.strip_prefix("ash ");
        if !version.is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit())) {
            return Self::Missing;
        }
        // An older one that has no names, or one that cannot use its files here.
        let answer = run_ash(&["status", "--json"]).unwrap_or_default();
        let Ok(answer) = serde_json::from_str::<Answer>(&answer) else {
            return Self::Missing;
        };
        let slots = answer.data.slots.into_iter();
        Self::Has(slots.map(|slot| (slot.name, slot.dir)).collect())
    }
}

/// `ash` finds the session by the directory that it is called in, among others.
fn ash(args: &[&str]) -> Command {
    let mut command = Command::new("ash");
    command.args(args).current_dir(called_in());
    command.stdin(Stdio::null());
    command
}

fn run_ash(args: &[&str]) -> Option<String> {
    let output = ash(args).stderr(Stdio::null()).output().ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    output.status.success().then_some(text)
}

fn call_ash(args: &[&str]) -> Result<(), Error> {
    let output = ash(args).output();
    let output = output.map_err(|error| failure(format!("cannot run 'ash': {error}")))?;
    if output.status.success() {
        return Ok(());
    }
    let message = String::from_utf8_lossy(&output.stderr);
    let message = message.trim().trim_start_matches("[ash] ");
    Err(failure(format!("ash: {message}")))
}

/// The file with the names of a session, for a system without `ash`.
struct Session {
    folder: PathBuf,
    id: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    names: Dirs,
}

impl Session {
    fn of_caller() -> Result<Self, Error> {
        Ok(Self {
            folder: folder(),
            id: session_id(|name| env::var_os(name), &called_in())?,
        })
    }

    fn file(&self) -> PathBuf {
        self.folder.join(format!("{}.json", self.id))
    }

    fn failed(&self, error: &io::Error) -> Error {
        let folder = self.folder.display();
        failure(format!("cannot use '{folder}', where names are: {error}"))
    }

    fn dirs(&self) -> Result<Dirs, Error> {
        let bytes = match fs::read(self.file()) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Dirs::new()),
            Err(error) => return Err(self.failed(&error)),
        };
        // Others could have made the folder, and lead to a wrong directory.
        check_owner(&self.folder).map_err(|error| self.failed(&error))?;
        let stored: Result<Stored, _> = serde_json::from_slice(&bytes);
        let stored = stored.map_err(|error| self.failed(&error.into()))?;
        Ok(stored.names)
    }

    fn update(&self, change: impl FnOnce(&mut Dirs)) -> Result<(), Error> {
        let update = || -> io::Result<()> {
            create_folder(&self.folder)?;
            let lock = File::create(self.folder.join("lock"))?;
            lock.lock()?;
            self.forget_old();
            let mut names = self.dirs().map_err(io::Error::other)?;
            change(&mut names);
            // Whoever reads the file sees either the old or the new content.
            let new = self.folder.join("new");
            fs::write(&new, serde_json::to_vec_pretty(&Stored { names })?)?;
            fs::rename(&new, self.file())
        };
        update().map_err(|error| self.failed(&error))
    }

    /// Counts as a use.
    fn touch(&self) {
        let file = File::options().append(true).open(self.file());
        let _ = file.and_then(|file| file.set_modified(SystemTime::now()));
    }

    fn forget_old(&self) {
        for entry in fs::read_dir(&self.folder).into_iter().flatten().flatten() {
            let modified = entry.metadata().and_then(|metadata| metadata.modified());
            let age = modified.ok().and_then(|time| time.elapsed().ok());
            let is_names = entry.path().extension() == Some(OsStr::new("json"));
            if is_names && age.is_some_and(|age| age > KEPT) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

/// The same rules as in `ash`, so that both speak of the same session.
fn session_id(env: impl Fn(&str) -> Option<OsString>, dir: &Path) -> Result<String, Error> {
    let given = |name| env(name).filter(|id: &OsString| !id.is_empty());
    if let Some(id) = given("ASH_SESSION") {
        let id = id.to_string_lossy().into_owned();
        return match is_session_id(&id) {
            true => Ok(id),
            false => Err(usage(format!(
                "invalid value '{}' for ASH_SESSION: only letters, digits, '.', '_' and '-' can \
                 be used, and at most 100 of them",
                on_one_line(&id)
            ))),
        };
    }
    if let Some(host) = given("CLAUDE_CODE_SESSION_ID") {
        let host = host.to_string_lossy();
        let id = format!("claude-{host}");
        return Ok(match is_session_id(&id) {
            true => id,
            false => format!("claude-{:016x}", hash(host.as_bytes())),
        });
    }
    let is_top = |dir: &&Path| dir.join(".git").exists();
    let top = dir.ancestors().find(is_top).unwrap_or(dir);
    let name = top.file_name().unwrap_or_default().to_string_lossy();
    let is_allowed = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    let name = name.chars().take(40);
    let name: String = name.map(|c| if is_allowed(c) { c } else { '_' }).collect();
    let hash = hash(top.as_os_str().as_encoded_bytes()) as u32;
    Ok(format!("{name}-{hash:08x}"))
}

/// It is the name of a file and must not lead to another folder.
fn is_session_id(id: &str) -> bool {
    let is_allowed = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    !id.is_empty() && id.chars().all(is_allowed) && id.len() <= 100 && id != "." && id != ".."
}

/// FNV-1a.
fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Without links and without `..`.
fn whole_path(dir: &Path) -> io::Result<PathBuf> {
    let whole = dir.canonicalize()?;
    if !whole.is_dir() {
        return Err(io::Error::other("it is not a directory"));
    }
    Ok(
        match whole.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
            Some(plain) if cfg!(windows) && !plain.starts_with("UNC") => plain.into(),
            _ => whole,
        },
    )
}

#[cfg(unix)]
fn folder() -> PathBuf {
    // SAFETY: takes nothing and cannot fail.
    let user = unsafe { libc::geteuid() };
    env::temp_dir().join(format!("ard-{user}"))
}

/// Windows has a folder for the temporary files of each user.
#[cfg(not(unix))]
fn folder() -> PathBuf {
    env::temp_dir().join("ard")
}

#[cfg(unix)]
fn create_folder(folder: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;

    match fs::DirBuilder::new().mode(0o700).create(folder) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
        _ => check_owner(folder),
    }
}

#[cfg(unix)]
fn check_owner(folder: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;

    let metadata = folder.symlink_metadata()?;
    // SAFETY: takes nothing and cannot fail.
    let user = unsafe { libc::geteuid() };
    if !metadata.is_dir() || metadata.uid() != user || metadata.mode() & 0o022 != 0 {
        return Err(io::Error::other(
            "it is not a folder that only you can change",
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn create_folder(folder: &Path) -> io::Result<()> {
    fs::create_dir_all(folder)
}

#[cfg(not(unix))]
fn check_owner(_: &Path) -> io::Result<()> {
    Ok(())
}

fn shown(dir: &Path) -> String {
    on_one_line(&dir.to_string_lossy())
}

fn usage(message: String) -> Error {
    Error::new(ErrorCode::Usage, message)
}

fn failure(message: String) -> Error {
    Error::new(ErrorCode::Io, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_told_from_revisions_and_packages() {
        for (arg, expected) in [
            ("@web", Some(("web", ""))),
            ("@web/src/a.rs:10-40", Some(("web", "/src/a.rs:10-40"))),
            ("@api-2/", Some(("api-2", "/"))),
            ("@", None),
            ("@-", None),
            ("@--", None),
            ("@~2", None),
            ("@^", None),
            ("@{u}", None),
            ("@{upstream}:a.rs", None),
            ("@:a.rs", None),
            ("@12", None),
            ("@Web", None),
            ("@all", None),
            ("@web:a.rs", None),
            ("web", None),
            ("a@web", None),
        ] {
            let found = split(OsStr::new(arg));
            let expected = expected.map(|(name, rest)| (name, OsStr::new(rest)));
            assert_eq!(found, expected, "{arg}");
        }
    }

    /// The expected values are from the tests and the source of `ash`.
    #[test]
    fn sessions_are_those_of_ash() {
        let of = |vars: &[(&str, &str)], dir: &str| {
            let env = |name: &str| {
                let found = vars.iter().find(|(key, _)| *key == name);
                found.map(|(_, value)| value.into())
            };
            session_id(env, Path::new(dir))
        };
        let host = ("CLAUDE_CODE_SESSION_ID", "0b1c-22");
        let own = ("ASH_SESSION", "task-42");
        assert_eq!(of(&[host, own], "/x").unwrap(), "task-42");
        assert_eq!(of(&[host], "/x").unwrap(), "claude-0b1c-22");
        let empty = ("ASH_SESSION", "");
        assert_eq!(of(&[host, empty], "/x").unwrap(), "claude-0b1c-22");
        assert!(of(&[("ASH_SESSION", "../x")], "/x").is_err());
        let odd = of(&[("CLAUDE_CODE_SESSION_ID", "../a b")], "/x").unwrap();
        assert!(is_session_id(&odd), "{odd}");
        assert_eq!(hash(b"foobar"), 0x8594_4171_f739_67e8);
        assert!(of(&[], "/no/such/dir x").unwrap().starts_with("dir_x-"));
    }
}
