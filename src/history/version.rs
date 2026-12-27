//! Files as they were in a revision, written as `HEAD~3:src/a.rs`.
//!
//! That is a path to everything else: headers show it, and commands take it.

use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};

use super::repository::{JjCommit, Repository};
use crate::diff::jj::fileset;
use crate::diff::vcs::{Found, failure, normalized, usage};
use crate::model::{Error, ErrorCode};
use crate::reader::on_one_line;
use crate::resume::{command_line, operand};

/// `REVISION:FILE`, taken apart. The revision is empty for what is staged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub revision: OsString,
    pub file: PathBuf,
}

impl Version {
    /// `None` if this can only be a path.
    pub fn parse(arg: &OsStr) -> Option<Self> {
        let bytes = arg.as_encoded_bytes();
        if cfg!(windows) {
            // `C:/a.rs`, and `\\?\C:\a.rs`, which no revision looks like.
            let colon = bytes.iter().position(|byte| *byte == b':')?;
            let is_drive = colon == 1 && bytes[0].is_ascii_alphabetic();
            if is_drive || bytes[..colon].contains(&b'\\') {
                return None;
            }
        }
        if bytes.starts_with(b"-") {
            return None;
        }
        let mut colon = colon_after_revision(bytes)?;
        // `:2:a.rs` is one side of a merge.
        if let [b':', b'0'..=b'3', b':', ..] = bytes {
            colon = 2;
        }
        // SAFETY: the text is split at an ASCII character.
        let part = |bytes| unsafe { OsStr::from_encoded_bytes_unchecked(bytes) };
        Some(Self {
            revision: part(&bytes[..colon]).to_owned(),
            file: part(&bytes[colon + 1..]).into(),
        })
    }

    pub fn to_path(&self) -> PathBuf {
        let mut path = self.revision.clone();
        path.push(":");
        path.push(&self.file);
        path.into()
    }

    /// The revision in messages.
    fn shown(&self) -> String {
        match self.revision.to_str() {
            Some("" | ":0") => "the staging area".to_owned(),
            _ => on_one_line(&self.revision.to_string_lossy()),
        }
    }
}

/// Dates such as `HEAD@{2024-01-31 10:00}` have a colon, too.
pub(crate) fn colon_after_revision(bytes: &[u8]) -> Option<usize> {
    let mut depth = 0;
    bytes.iter().position(|byte| {
        match byte {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            _ => {}
        }
        *byte == b':' && depth <= 0
    })
}

/// A version of a file, found in its repository.
pub(crate) struct Located {
    /// As git takes it.
    pub revision: OsString,
    /// Set if jj had to say which revision this is.
    pub jj: Option<JjCommit>,
    /// From the root of the repository.
    pub path: PathBuf,
    /// The content has all sides of a conflict that jj recorded.
    pub has_conflict: bool,
    pub bytes: Vec<u8>,
}

/// The content of a file that is not on disk. `None` if the path cannot mean a
/// version of a file. `missing` says that there is no file of that name.
pub(crate) fn read(path: &Path, missing: &Error) -> Option<Result<Vec<u8>, Error>> {
    let version = Version::parse(path.as_os_str())?;
    let repository = Repository::new(Found::holding_version(&version.file).ok()?);
    let located = locate(&version, &repository, Some(missing));
    Some(located.map(|located| located.bytes))
}

/// Finds a version. `missing` is the error for a name that is no version either.
pub(crate) fn locate(
    version: &Version,
    repository: &Repository,
    missing: Option<&Error>,
) -> Result<Located, Error> {
    let shown = version.shown();
    let unknown = |what: &str| {
        let missing = missing.map_or_else(String::new, |error| format!("{error}; "));
        failure(format!("{missing}'{shown}' is no revision of {what}"))
    };
    let candidates = candidates(version, repository)?;
    let mut jj = None;
    if repository.has_git {
        if repository.has_jj && version.revision == "@" {
            return Err(usage(format!(
                "'@' is HEAD in git and the working copy in jj; write 'HEAD:{0}' or '{0}'",
                version.file.display()
            )));
        }
        let found = look_up(repository, &version.revision, &candidates)?;
        let is_known = version.revision.as_encoded_bytes().starts_with(b":")
            || version.revision.is_empty()
            || found.iter().any(|(_, object)| *object != Object::Missing)
            || !repository.git_objects(&version.revision)?.is_empty();
        if is_known {
            return pick(version, repository, version.revision.clone(), None, found);
        }
        if !repository.has_jj {
            return Err(unknown("git"));
        }
    }
    if let Some(revset) = version.revision.to_str().filter(|text| !text.is_empty()) {
        match repository.jj_commit(revset) {
            Ok(commit) => jj = Some(commit),
            Err(error) if error.code == ErrorCode::Usage => return Err(error),
            // Whatever jj itself says is about the name.
            Err(error) if error.message.starts_with("jj: ") => {}
            Err(error) => return Err(error),
        }
    }
    let Some(commit) = jj else {
        return Err(unknown(if repository.has_git {
            "git or jj"
        } else {
            "jj"
        }));
    };
    let id = OsString::from(&commit.id);
    let found = look_up(repository, &id, &candidates)?;
    pick(version, repository, id, Some(commit), found)
}

/// Where the file can be, from the root. As in git, `HEAD:a.rs` starts at the
/// root and `HEAD:./a.rs` in the current directory. The first form is also
/// taken for a path like all others here, which start in the current directory.
fn candidates(version: &Version, repository: &Repository) -> Result<Vec<PathBuf>, Error> {
    let file = &version.file;
    let from_here = repository.places.rooted(file)?;
    let is_plain = matches!(file.components().next(), Some(Component::Normal(_)));
    if !is_plain {
        return Ok(vec![from_here]);
    }
    let from_root = normalized(file);
    if from_root == from_here {
        return Ok(vec![from_root]);
    }
    Ok(vec![from_here, from_root])
}

impl Repository {
    pub fn is_directory(&self, revision: &OsStr, path: &Path) -> bool {
        let found = look_up(self, revision, &[path.to_owned()]);
        found.is_ok_and(|found| found[0].1 == Object::Directory)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Object {
    Missing,
    File(Vec<u8>),
    Directory,
    /// A link to somewhere else than a file of the same revision.
    Link(String),
    Other(&'static str),
}

/// Asks for several paths at once.
fn look_up(
    repository: &Repository,
    revision: &OsStr,
    paths: &[PathBuf],
) -> Result<Vec<(PathBuf, Object)>, Error> {
    let mut input = Vec::new();
    for path in paths {
        let path = to_git(path);
        if path.contains(&b'\n') || revision.as_encoded_bytes().contains(&b'\n') {
            return Err(usage("a name with a line break cannot be looked up"));
        }
        input.extend(revision.as_encoded_bytes());
        input.push(b':');
        input.extend(path);
        input.push(b'\n');
    }
    let args = ["cat-file", "--batch", "--follow-symlinks"];
    let output = repository.git(&args, &input)?.checked("git")?.stdout;
    let mut rest = &output[..];
    let mut found = Vec::new();
    for path in paths {
        let object = next_object(&mut rest)
            .ok_or_else(|| failure("git cat-file printed something unexpected"))?;
        found.push((path.clone(), object));
    }
    Ok(found)
}

/// Takes one answer of `git cat-file --batch` off the output.
fn next_object(output: &mut &[u8]) -> Option<Object> {
    let end = output.iter().position(|byte| *byte == b'\n')?;
    let head = String::from_utf8_lossy(&output[..end]).into_owned();
    *output = &output[end + 1..];
    if head.ends_with(" missing") {
        return Some(Object::Missing);
    }
    if head.ends_with(" ambiguous") {
        return Some(Object::Other("ambiguous: several objects start like that"));
    }
    if head.ends_with(" submodule") {
        return Some(Object::Missing);
    }
    let words: Vec<&str> = head.split(' ').collect();
    let (kind, size) = match words[..] {
        [_, kind, size] => (kind, size),
        [kind, size] => (kind, size),
        _ => return None,
    };
    let size: usize = size.parse().ok()?;
    let content = output.get(..size)?;
    *output = output.get(size + 1..)?;
    let target = || String::from_utf8_lossy(content).into_owned();
    Some(match kind {
        "blob" => Object::File(content.to_vec()),
        "tree" => Object::Directory,
        "symlink" => Object::Link(target()),
        "dangling" => Object::Other("a symbolic link to something that does not exist there"),
        "loop" => Object::Other("a symbolic link that leads back to itself"),
        "notdir" => Object::Missing,
        _ => Object::Other("not a file"),
    })
}

/// Takes the one path that exists, or says why there is none.
fn pick(
    version: &Version,
    repository: &Repository,
    revision: OsString,
    jj: Option<JjCommit>,
    found: Vec<(PathBuf, Object)>,
) -> Result<Located, Error> {
    let shown = version.shown();
    let given = on_one_line(&version.to_path().to_string_lossy());
    let refuse = |why: String| Err(failure(format!("cannot read '{given}': {why}")));
    let first = found[0].0.clone();
    let mut existing = found
        .into_iter()
        .filter(|(_, object)| *object != Object::Missing);
    let Some((path, object)) = existing.next() else {
        return refuse(why_missing(repository, &revision, &shown, &first));
    };
    if let Some((other, _)) = existing.next() {
        let command = |path: &Path| {
            let version = Version {
                file: from_here(repository, path),
                ..version.clone()
            };
            version.to_path().display().to_string()
        };
        return Err(usage(format!(
            "'{given}' is both '{}', from the current directory, and '{}', from the root; \
             write one of these",
            command(&path),
            command(&other),
        )));
    }
    let conflict = conflicted(repository, &revision, &path);
    match object {
        Object::File(bytes) => Ok(Located {
            revision,
            jj,
            path,
            has_conflict: conflict.is_some(),
            bytes: conflict.unwrap_or(bytes),
        }),
        Object::Directory => refuse(format!("it is a directory in {shown}")),
        Object::Link(target) => refuse(format!(
            "it is a symbolic link to '{}', outside of {shown}",
            on_one_line(&target)
        )),
        Object::Other(what) => refuse(format!("it is {what}")),
        Object::Missing => unreachable!("only paths that exist are left"),
    }
}

/// A file with a conflict that jj recorded in a commit. In the store of git,
/// such a commit has one side of the conflict, and all of them in directories.
pub(crate) fn conflicted(
    repository: &Repository,
    revision: &OsStr,
    path: &Path,
) -> Option<Vec<u8>> {
    let marker = Path::new(".jjconflict-side-0");
    if !repository.has_jj || !repository.is_directory(revision, marker) {
        return None;
    }
    let mut commit = revision.to_owned();
    commit.push("^{commit}");
    let commit = repository.git_objects(&commit).ok()?;
    let commit = commit.first()?;
    let fileset = fileset("root-file", path).ok()?;
    let is_conflict = "conflict ++ \"\\n\"";
    let args = ["file", "list", "-r", commit, "-T", is_conflict, &fileset];
    if repository.jj(&args).ok()?.trim_ascii() != b"true" {
        return None;
    }
    repository
        .jj(&["file", "show", "-r", commit, &fileset])
        .ok()
}

fn why_missing(repository: &Repository, revision: &OsStr, shown: &str, path: &Path) -> String {
    let instead = |dir: &Path, version: &Version| {
        let dir = repository.places.shown(dir).into();
        let version = version.to_path().into();
        let args = ["ard".into(), "-C".into(), dir, "read".into(), version];
        let command = command_line(&args);
        command.map_or(String::new(), |command| format!("; to read it: {command}"))
    };
    if let Some((submodule, commit)) = submodule(repository, revision, path) {
        let dir = repository.places.shown(&submodule);
        let dir = dir.display();
        let Ok(inside) = path.strip_prefix(&submodule) else {
            return format!("'{dir}' is a submodule");
        };
        if inside.as_os_str().is_empty() {
            return format!("it is a submodule, at commit {commit}");
        }
        let version = Version {
            revision: commit.into(),
            file: inside.into(),
        };
        return format!("'{dir}' is a submodule{}", instead(&submodule, &version));
    }
    let on_disk = repository.places.on_disk(path);
    if let Some(dir) = on_disk.ancestors().skip(1).find(|dir| dir.is_dir())
        && let Some(other) = Found::on_disk(dir)
        && let Ok(top) = other.root.strip_prefix(&*repository.root)
        && let Ok(inside) = path.strip_prefix(top)
        && !top.as_os_str().is_empty()
    {
        let version = Version {
            revision: revision.into(),
            file: inside.into(),
        };
        let dir = repository.places.shown(top);
        let hint = instead(top, &version);
        return format!("'{}' is a repository of its own{hint}", dir.display());
    }
    let file = operand(&repository.places.shown(path));
    let command = command_line(&["ard".into(), "log".into(), file]);
    let hint = command.map_or(String::new(), |command| {
        format!("; '{command}' shows whether it was renamed or deleted")
    });
    format!("there is no such file in {shown}{hint}")
}

/// The submodule that a path is in, and its commit.
fn submodule(repository: &Repository, revision: &OsStr, path: &Path) -> Option<(PathBuf, String)> {
    let mut args: Vec<OsString> = vec!["ls-tree".into(), "-z".into(), "--full-tree".into()];
    args.push(revision.into());
    args.push("--".into());
    let dirs = path.ancestors().filter(|dir| !dir.as_os_str().is_empty());
    args.extend(dirs.map(OsString::from));
    let output = repository.git(&args, &[]).ok()?;
    let mut entries = output.stdout.split(|byte| *byte == 0);
    let entry = entries.find(|entry| entry.starts_with(b"160000 "))?;
    let tab = entry.iter().position(|byte| *byte == b'\t')?;
    let commit = String::from_utf8_lossy(&entry[..tab]).into_owned();
    let commit = commit.rsplit(' ').next()?.chars().take(12).collect();
    Some((crate::diff::vcs::path_from_bytes(&entry[tab + 1..]), commit))
}

/// The path from the current directory, marked as such as git wants it.
pub(crate) fn from_here(repository: &Repository, path: &Path) -> PathBuf {
    let relative = repository.places.shown(path);
    let is_at_root = repository
        .places
        .shown(Path::new(""))
        .as_os_str()
        .is_empty();
    if is_at_root || relative.is_absolute() || relative.starts_with("..") {
        relative
    } else {
        let mut marked = OsString::from("./");
        marked.push(relative);
        marked.into()
    }
}

/// A path as git takes it on every system.
pub(crate) fn to_git(path: &Path) -> Vec<u8> {
    let bytes = path.as_os_str().as_encoded_bytes().to_vec();
    if cfg!(windows) {
        let slash = |byte| if byte == b'\\' { b'/' } else { byte };
        return bytes.into_iter().map(slash).collect();
    }
    bytes
}

/// The name of a file in a revision, given on its own as with `-r`. For the
/// working copy of jj that is the file itself.
pub fn at(revision: &str, file: &Path) -> Result<PathBuf, Error> {
    let repository = Repository::new(Found::holding_version(file)?);
    let from_root = repository.places.rooted(file)?;
    let file = from_here(&repository, &from_root);
    let version = |revision: OsString| Version {
        revision,
        file: file.clone(),
    };
    if repository.has_jj {
        let commit = repository.jj_commit(revision)?;
        if commit.is_working_copy() {
            return Ok(repository.places.shown(&from_root));
        }
        // git knows only the commit, and jj has a shorter name.
        let name = if repository.has_git {
            commit.id.chars().take(12).collect()
        } else {
            commit.name
        };
        return Ok(version(name.into()).to_path());
    }
    let whole = version(revision.into());
    if !revision.is_empty() && Version::parse(whole.to_path().as_os_str()).as_ref() == Some(&whole)
    {
        return Ok(whole.to_path());
    }
    // Such as `:/fix`, which would not be told from the file.
    match &repository.git_objects(OsStr::new(revision))?[..] {
        [commit] => Ok(version(commit.chars().take(12).collect::<String>().into()).to_path()),
        _ => Err(failure(format!("'{revision}' is no revision of git"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(arg: &str) -> Option<(String, String)> {
        let version = Version::parse(OsStr::new(arg))?;
        Some((
            version.revision.to_str()?.to_owned(),
            version.file.to_str()?.to_owned(),
        ))
    }

    #[test]
    fn a_version_is_a_revision_and_a_file() {
        for (arg, revision, file) in [
            ("HEAD~3:src/a.rs", "HEAD~3", "src/a.rs"),
            ("origin/main:./a.rs", "origin/main", "./a.rs"),
            ("v1.0^{commit}:a:b.rs", "v1.0^{commit}", "a:b.rs"),
            (
                "HEAD@{2024-01-31 10:00}:a.rs",
                "HEAD@{2024-01-31 10:00}",
                "a.rs",
            ),
            (":a.rs", "", "a.rs"),
            (":2:a.rs", ":2", "a.rs"),
            ("HEAD:", "HEAD", ""),
        ] {
            let expected = Some((revision.to_owned(), file.to_owned()));
            assert_eq!(parts(arg), expected, "{arg}");
        }
        assert_eq!(parts("src/a.rs"), None);
        assert_eq!(parts("--all:a.rs"), None);
        let is_path = cfg!(windows);
        assert_eq!(parts("C:/a.rs").is_none(), is_path);
        assert_eq!(parts(r"\\?\C:\a.rs").is_none(), is_path);
    }

    #[test]
    fn answers_of_git_are_taken_apart() {
        let mut output =
            &b"12ab blob 3\na\nb\nHEAD:x y missing\nsymlink 4\n../x\n34cd tree 0\n\n"[..];
        assert_eq!(next_object(&mut output), Some(Object::File(b"a\nb".into())));
        assert_eq!(next_object(&mut output), Some(Object::Missing));
        assert_eq!(next_object(&mut output), Some(Object::Link("../x".into())));
        assert_eq!(next_object(&mut output), Some(Object::Directory));
        assert_eq!(next_object(&mut output), None);
    }
}
