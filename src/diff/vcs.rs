//! The repository: which tool to ask, what to compare, and paths in it.

use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::ops::Deref;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use super::git::Git;
use super::jj::{AS_RECORDED, Jj};
use super::patch::FilePatch;
use crate::lookup::is_name_before_file;
use crate::model::{Error, ErrorCode};
use crate::resume::{command_line, operand};

/// Lines of context that take in every file up to the size limit of outlines.
pub const WHOLE_FILE: usize = 100_000_000;
/// Characters of paths in one call. Windows allows 32,767 for all arguments.
const MAX_PATHS: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Added,
    Copied,
    Deleted,
    Modified,
    Renamed,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Copied => "copied",
            Self::Deleted => "deleted",
            Self::Modified => "modified",
            Self::Renamed => "renamed",
        }
    }
}

/// One changed file. Paths start at the root of the repository.
#[derive(Debug, Clone)]
pub struct Change {
    pub status: Status,
    pub path: PathBuf,
    /// Differs from `path` for a renamed or copied file.
    pub old_path: PathBuf,
    /// As Git writes them. `0` where the file does not exist.
    pub old_mode: u32,
    pub new_mode: u32,
    /// Added and removed lines, if they are known without reading the file.
    pub counts: Option<(usize, usize)>,
    pub is_binary: bool,
    pub is_conflict: bool,
    pub is_untracked: bool,
}

/// What the arguments ask for.
#[derive(Debug, Default)]
pub struct Request {
    /// Revisions as `git diff` takes them, then a file and a name in it.
    pub args: Vec<OsString>,
    /// What follows `--`: only a file and a name.
    pub operands: Vec<OsString>,
    pub is_staged: bool,
    /// Revisions of jj.
    pub revisions: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    /// In jj, take the working copy as it was last recorded.
    pub ignore_working_copy: bool,
}

pub enum Source {
    Git(Git),
    Jj(Jj),
}

impl Source {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Git(_) => "git",
            Self::Jj(_) => "jj",
        }
    }

    /// The changed files, below `target` if that is given.
    pub fn list(&mut self, target: Option<&Path>) -> Result<Vec<Change>, Error> {
        match self {
            Self::Git(git) => git.list(target),
            Self::Jj(jj) => jj.list(target),
        }
    }

    /// The patches of some of these files, in the same order. One is missing
    /// if the tool does not print it.
    pub fn fetch(
        &self,
        changes: &[&Change],
        context: usize,
    ) -> Result<Vec<Option<FilePatch>>, Error> {
        match self {
            Self::Git(git) => git.fetch(changes, context),
            Self::Jj(jj) => jj.fetch(changes, context),
        }
    }
}

/// A request in the repository it is about.
pub struct Resolved {
    pub source: Source,
    pub places: Places,
    /// What is compared, for the header.
    pub title: String,
    /// The arguments that say so, for further commands.
    pub options: Vec<OsString>,
    pub revisions: Vec<OsString>,
    /// Whether file names have to follow a `--`.
    pub needs_separator: bool,
    /// Whether one more revision could follow, so that a file may look like one.
    takes_revisions: bool,
    /// The file or directory as it was given.
    pub file: Option<PathBuf>,
    pub name: Option<String>,
    /// How to give revisions here, if a file name may have been meant as one.
    pub revision_hint: &'static str,
}

impl Resolved {
    /// Whether a command with this file needs a `--` before it.
    pub fn is_like_revision(&self, file: &Path) -> Result<bool, Error> {
        match &self.source {
            Source::Git(git) if self.takes_revisions => Ok(git.sides(file.as_os_str())? > 0),
            _ => Ok(false),
        }
    }
}

impl Request {
    pub fn resolve(&self) -> Result<Resolved, Error> {
        let (found, places) = Found::for_args(&self.args, &self.operands)?;
        let has_jj_options = self.revisions.is_some() || self.from.is_some() || self.to.is_some();
        if has_jj_options {
            if !found.has_jj {
                return Err(usage(
                    "-r, --from and --to take revisions of jj, and this is a git repository; \
                     write 'ard diff A..B', or 'ard diff A' to compare with the working tree",
                ));
            }
            return self.with_jj(&found, places);
        }
        if self.ignore_working_copy && !found.has_jj {
            return Err(usage(
                "--ignore-working-copy is for jj, which records the working copy, and this is a \
                 git repository",
            ));
        }
        if !found.has_git {
            if self.is_staged {
                return Err(usage(
                    "jj has no staging area; 'ard diff' shows all changes in the working copy",
                ));
            }
            return self.with_jj(&found, places);
        }
        self.with_git(&found, places)
    }

    fn with_jj(&self, found: &Found, places: Places) -> Result<Resolved, Error> {
        let mut options = Vec::new();
        let mut option = |name: &str, value: &Option<String>| {
            if let Some(value) = value {
                options.push(OsString::from(name));
                options.push(value.into());
            }
        };
        option("-r", &self.revisions);
        option("--from", &self.from);
        option("--to", &self.to);
        let ignores_working_copy = self.ignore_working_copy;
        let jj = Jj::new(&found.root, options.clone(), ignores_working_copy);
        let working_copy = match ignores_working_copy {
            true => "changes in @, as jj last recorded it",
            false => "changes in @, the working copy",
        };
        let side = |given: &Option<String>| given.clone().unwrap_or_else(|| "@".to_owned());
        let title = match &self.revisions {
            Some(revisions) => format!("changes in {revisions}"),
            None if options.is_empty() => working_copy.to_owned(),
            None => format!("{} to {}", side(&self.from), side(&self.to)),
        };
        if ignores_working_copy {
            options.push(AS_RECORDED.into());
        }
        let (file, name) = file_and_name(self.args.iter().chain(&self.operands))?;
        Ok(Resolved {
            source: Source::Jj(jj),
            places,
            title,
            options,
            revisions: Vec::new(),
            needs_separator: false,
            takes_revisions: false,
            file,
            name,
            revision_hint: "give revisions of jj with -r, or with --from and --to",
        })
    }

    fn with_git(&self, found: &Found, places: Places) -> Result<Resolved, Error> {
        let git = |revisions, to_working_tree| Git::new(&found.root, revisions, to_working_tree);
        let probe = git(Vec::new(), false);
        let has_commit = match probe.head() {
            Ok(head) => head,
            // Without git, jj can still answer the plain request.
            Err(Failure::Missing(_)) if found.has_jj && !self.is_staged && self.args.len() <= 2 => {
                return self.with_jj(found, places);
            }
            Err(failure) => return Err(failure.into()),
        };

        let mut revisions = Vec::new();
        let mut rest = &self.args[..];
        let mut is_range = false;
        while let [first, after @ ..] = rest
            && revisions.len() < 2
            && !is_range
        {
            let sides = probe.sides(first)?;
            if sides == 0 {
                break;
            }
            if places.cwd.join(first).symlink_metadata().is_ok() {
                return Err(ambiguous(first));
            }
            is_range = sides > 1;
            revisions.push(first.clone());
            rest = after;
        }
        if self.is_staged && (is_range || revisions.len() > 1) {
            return Err(usage(
                "--staged compares what is staged with one commit, HEAD by default",
            ));
        }
        if self.ignore_working_copy {
            if revisions.is_empty() && !self.is_staged {
                return self.with_jj(found, places);
            }
            if !is_range && revisions.len() < 2 {
                return Err(usage(
                    "revisions of git are compared with the files as they are, unless there are \
                     two; with --ignore-working-copy, give revisions of jj with -r, or with \
                     --from and --to",
                ));
            }
        }
        let (file, name) = file_and_name(rest.iter().chain(&self.operands))?;

        let text = |revision: &OsString| revision.to_string_lossy().into_owned();
        let title = match &revisions[..] {
            [] if self.is_staged => "staged changes".to_owned(),
            [] => "uncommitted changes".to_owned(),
            [one] if self.is_staged => format!("staged changes since {}", text(one)),
            [range] if is_range => text(range),
            [one] => format!("{} to the working tree", text(one)),
            [from, to, ..] => format!("{} to {}", text(from), text(to)),
        };
        let to_working_tree = !self.is_staged && !is_range && revisions.len() < 2;
        if found.has_jj && revisions.is_empty() && !self.is_staged {
            // Git knows only the first parent of the working copy, and has no
            // conflicts in commits.
            let recorded = Jj::new(&found.root, Vec::new(), true)
                .parents()
                .unwrap_or_default();
            let (first, needs_jj) = recorded;
            if needs_jj && Some(first) == has_commit {
                return self.with_jj(found, places);
            }
        }
        let mut arguments: Vec<OsString> = revisions.clone();
        if self.is_staged {
            arguments.insert(0, "--cached".into());
        } else if revisions.is_empty() {
            arguments.push(match has_commit {
                Some(_) => "HEAD".into(),
                None => probe.empty_tree()?.into(),
            });
        }
        let mut options = Vec::new();
        if self.is_staged {
            options.push("--staged".into());
        }
        Ok(Resolved {
            source: Source::Git(git(arguments, to_working_tree)),
            places,
            title,
            options,
            needs_separator: !self.operands.is_empty(),
            takes_revisions: !is_range && revisions.len() < 2,
            revisions,
            file,
            name,
            revision_hint: if found.has_jj {
                "it is no revision of git; give revisions of jj with -r, or with --from and --to"
            } else {
                "it is no revision either"
            },
        })
    }
}

/// Fails for a name with a directory after it.
pub fn check_not_in_directory(first: &OsStr, second: &OsStr) -> Result<(), Error> {
    if Path::new(first).symlink_metadata().is_ok() || !Path::new(second).is_dir() {
        return Ok(());
    }
    let command: [OsString; 4] = [
        "ard".into(),
        "symbol".into(),
        operand(Path::new(second)),
        first.into(),
    ];
    Err(usage(format!(
        "a name can only be looked for in one file, and '{}' is a directory; to see which file \
         has it: {}",
        second.display(),
        command_line(&command).unwrap_or_default()
    )))
}

/// A file, then a name in it. The other order is fine if it is clear.
pub fn file_and_name<'a>(
    args: impl Iterator<Item = &'a OsString>,
) -> Result<(Option<PathBuf>, Option<String>), Error> {
    let mut args = args;
    let (mut file, mut name) = (args.next(), args.next());
    if let (Some(first), Some(second)) = (file, name) {
        if is_name_before_file(first, second) {
            (file, name) = (name, file);
        } else {
            check_not_in_directory(first, second)?;
        }
    }
    let file = file.map(PathBuf::from);
    let name = name.map(|name| name.to_string_lossy().into_owned());
    if let Some(name) = &name
        && name.starts_with("--")
    {
        return Err(usage(format!("put '{name}' before the '--'")));
    }
    match args.next() {
        None => Ok((file, name)),
        Some(extra) => Err(usage(format!(
            "unexpected argument '{}': after the revisions come one file and one name in it",
            extra.display()
        ))),
    }
}

fn ambiguous(arg: &OsStr) -> Error {
    let command = |args: &[&OsStr]| {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        command_line(&args).unwrap_or_default()
    };
    let (ard, diff, dashes) = (OsStr::new("ard"), OsStr::new("diff"), OsStr::new("--"));
    usage(format!(
        "'{}' is both a revision and a file; for the file, use '{}'; for the revision, name it \
         in full, such as 'refs/heads/{0}'",
        arg.display(),
        command(&[ard, diff, dashes, &operand(Path::new(arg))]),
    ))
}

pub fn usage(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::Usage, message)
}

pub fn failure(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::Io, message)
}

/// The top directory of a repository, where git and jj are run.
#[derive(Debug, Clone)]
pub struct Root {
    dir: PathBuf,
    /// Variables such as `GIT_DIR` are about another repository.
    ignores_variables: bool,
}

impl Deref for Root {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.dir
    }
}

/// Tie git to a repository, whatever directory it runs in, as in a hook.
pub const GIT_VARIABLES: [&str; 10] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_GRAFT_FILE",
];

/// A repository.
pub struct Found {
    pub root: Root,
    pub has_git: bool,
    pub has_jj: bool,
}

impl Found {
    /// The one that the current directory belongs to.
    pub fn here() -> Result<(Self, Places), Error> {
        let cwd = current_dir()?;
        let found = Self::above(&cwd)?;
        let places = Places::new(&found.root, &cwd);
        Ok((found, places))
    }

    /// The one that a file or directory belongs to, which need not exist any
    /// more: not always that of the current directory, which can also have
    /// others inside.
    pub fn holding(given: &Path) -> Result<(Self, Places), Error> {
        let cwd = current_dir()?;
        let whole = normalized(&cwd.join(given));
        let here = Self::above(&cwd);
        let there = Self::around(&whole);
        // With variables of git, the files can be anywhere.
        let is_inside = |here: &Self| whole.starts_with(&*here.root);
        if let Ok(here) = here
            && there.as_ref().map_or_else(
                || is_inside(&here),
                |(there, _)| here.is_same(there) || here.has_submodule(&whole, there),
            )
        {
            let places = Places::new(&here.root, &cwd);
            return Ok((here, places));
        }
        let (found, is_as_given) = there.ok_or_else(|| in_no_repository(given))?;
        let form = match given.is_absolute() || !is_as_given {
            true => Form::Whole,
            false => Form::FromCwd,
        };
        let places = Places {
            form,
            ..Places::new(&found.root, &cwd)
        };
        Ok((found, places))
    }

    /// The one that is meant by `REVISION:FILE`. As in git, a relative path is
    /// one of the current repository, also if there is another inside of it.
    pub fn holding_version(file: &Path) -> Result<(Self, Places), Error> {
        if !file.is_absolute()
            && let Ok((found, places)) = Self::here()
            && places.rooted(file).is_ok()
        {
            return Ok((found, places));
        }
        Self::holding(file)
    }

    /// The one that arguments are about: revisions, then a file and a name.
    pub fn for_args(args: &[OsString], operands: &[OsString]) -> Result<(Self, Places), Error> {
        let all = || operands.iter().chain(args).map(Path::new);
        let is_path = |arg: &&Path| {
            let first = arg.components().next();
            !matches!(first, None | Some(Component::Normal(_))) || arg.symlink_metadata().is_ok()
        };
        // A file that is gone. A branch can have a slash, too, but seldom one
        // after the name of a directory.
        let may_be_path = |arg: &&Path| {
            let dir = arg.parent();
            dir.is_some_and(|dir| !dir.as_os_str().is_empty() && dir.is_dir())
        };
        match all().find(is_path).or_else(|| all().find(may_be_path)) {
            Some(path) => Self::holding(path),
            None => Self::here(),
        }
    }

    fn above(cwd: &Path) -> Result<Self, Error> {
        if std::env::var_os("GIT_DIR").is_some() {
            // As in a hook. Git knows what the variable stands for.
            let dir = Root {
                dir: cwd.to_owned(),
                ignores_variables: false,
            };
            let root = run("git", &["rev-parse", "--show-toplevel"], &dir)?;
            return Ok(Self {
                root: Root {
                    dir: path_from_bytes(root.stdout.trim_ascii_end()),
                    ..dir
                },
                has_git: true,
                has_jj: false,
            });
        }
        let found = Self::on_disk(cwd).ok_or_else(|| in_no_repository(cwd))?;
        Ok(Self {
            root: Root {
                ignores_variables: false,
                ..found.root
            },
            ..found
        })
    }

    /// The closest directory from this one upwards that is a repository.
    pub fn on_disk(dir: &Path) -> Option<Self> {
        dir.ancestors().find_map(|dir| {
            let has_git = dir.join(".git").exists();
            let has_jj = dir.join(".jj").is_dir();
            (has_git || has_jj).then(|| Self {
                root: Root {
                    dir: dir.to_owned(),
                    ignores_variables: true,
                },
                has_git,
                has_jj,
            })
        })
    }

    /// The one around a path, and whether the path leads there by its names
    /// alone, without symbolic links.
    fn around(whole: &Path) -> Option<(Self, bool)> {
        let is_link = whole.is_symlink();
        let start = if whole.is_dir() && !is_link {
            whole
        } else {
            whole.parent()?
        };
        let dir = start.ancestors().find(|dir| dir.is_dir())?;
        let real = |path: &Path| path.canonicalize().ok();
        let by_name = Self::on_disk(dir);
        let by_link = real(dir).and_then(|dir| Self::on_disk(&dir));
        match (by_name, by_link) {
            (Some(one), Some(other)) if one.is_same(&other) => Some((one, true)),
            (_, Some(other)) => Some((other, false)),
            // A link in a repository is a file there, and any other one is only
            // another name.
            (_, None) if is_link => Some((Self::on_disk(&real(whole)?)?, false)),
            (one, None) => Some((one?, true)),
        }
    }

    fn is_same(&self, other: &Self) -> bool {
        let real = |found: &Self| found.root.canonicalize().ok();
        self.root.dir == other.root.dir || real(self).is_some_and(|dir| Some(dir) == real(other))
    }

    /// Whether `whole` is the top of a submodule, which is something like a file
    /// to the repository that has it.
    fn has_submodule(&self, whole: &Path, submodule: &Self) -> bool {
        let places = Places::new(&self.root, &self.root);
        let is_top = whole.canonicalize().ok() == submodule.root.canonicalize().ok();
        let Some(path) = places.rooted(whole).ok().filter(|_| is_top) else {
            return false;
        };
        let args = [OsStr::new("ls-files"), "--stage".as_ref(), "--".as_ref()];
        let args = [&args[..], &[path.as_os_str()]].concat();
        let listed = self.has_git.then(|| run("git", &args, &self.root).ok());
        listed.flatten().is_some_and(|output| {
            let entry = output.stdout;
            entry.starts_with(b"160000 ")
        })
    }
}

fn current_dir() -> Result<PathBuf, Error> {
    std::env::current_dir()
        .map_err(|error| failure(format!("cannot tell the current directory: {error}")))
}

fn in_no_repository(path: &Path) -> Error {
    failure(format!(
        "'{}' is not in a git or jj repository",
        path.display()
    ))
}

/// How to write the path of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    /// From the current directory, which is in the same repository.
    Inside,
    /// From the current directory, although that is elsewhere.
    FromCwd,
    /// From the root of the file system.
    Whole,
}

/// Turns paths as they are given into paths from the root, and back.
pub struct Places {
    root: PathBuf,
    cwd: PathBuf,
    form: Form,
}

impl Places {
    fn new(root: &Path, cwd: &Path) -> Self {
        Self {
            root: root.to_owned(),
            cwd: cwd.to_owned(),
            form: Form::Inside,
        }
    }

    /// Whether an argument names something in the current directory.
    pub fn is_on_disk(&self, given: &OsStr) -> bool {
        self.cwd.join(given).symlink_metadata().is_ok()
    }

    /// Where a file of the repository is on disk.
    pub fn on_disk(&self, path: &Path) -> PathBuf {
        self.root.join(path)
    }

    /// The path from the root, empty for the root itself. The file need not
    /// exist.
    pub fn rooted(&self, given: &Path) -> Result<PathBuf, Error> {
        let whole = normalized(&self.cwd.join(given));
        let below = |path: &Path, root: &Path| path.strip_prefix(root).map(Path::to_owned).ok();
        let found = below(&whole, &self.root).or_else(|| {
            // Another name for the same directory, through a symbolic link.
            let root = self.root.canonicalize().ok()?;
            let existing = whole.ancestors().skip(1).find(|dir| dir.exists())?;
            let rest = whole.strip_prefix(existing).ok()?;
            let real = existing.canonicalize().ok()?.join(rest);
            below(&real, &root).or_else(|| below(&whole.canonicalize().ok()?, &root))
        });
        found.ok_or_else(|| {
            failure(format!(
                "'{}' is outside of the repository '{}'",
                given.display(),
                self.root.display()
            ))
        })
    }

    /// The path that every command here takes: from the current directory,
    /// unless the whole path of a file in another repository was given.
    pub fn shown(&self, path: &Path) -> PathBuf {
        let whole;
        let (base, path) = match self.form {
            Form::Inside => {
                let base = self.cwd.strip_prefix(&self.root).unwrap_or(Path::new(""));
                (base, path)
            }
            Form::FromCwd => {
                whole = self.root.join(path);
                (self.cwd.as_path(), whole.as_path())
            }
            // Without a slash at the end.
            Form::Whole => return self.root.join(path).components().collect(),
        };
        let shared = base
            .components()
            .zip(path.components())
            .take_while(|(a, b)| a == b)
            .count();
        let up = base.components().skip(shared).map(|_| Component::ParentDir);
        let relative: PathBuf = up.chain(path.components().skip(shared)).collect();
        // Every shell on Windows takes `/`, but Git Bash drops `\`.
        match relative.to_str() {
            Some(text) if cfg!(windows) => text.replace('\\', "/").into(),
            _ => relative,
        }
    }
}

/// Resolves `.` and `..` by the names alone.
pub fn normalized(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Why a tool gave no answer.
pub enum Failure {
    Missing(&'static str),
    Failed(Error),
}

impl From<Failure> for Error {
    fn from(failed: Failure) -> Self {
        match failed {
            Failure::Missing(program) => {
                failure(format!("'{program}' is not installed, or not on PATH"))
            }
            Failure::Failed(error) => error,
        }
    }
}

pub struct Output {
    pub is_success: bool,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

/// Runs a tool in `dir` and returns whatever it prints.
pub fn call(
    program: &'static str,
    args: &[impl AsRef<OsStr>],
    dir: &Root,
) -> Result<Output, Failure> {
    call_with(program, args, dir, &[])
}

/// Like `call`, with something to read, which has to be short.
pub fn call_with(
    program: &'static str,
    args: &[impl AsRef<OsStr>],
    dir: &Root,
    input: &[u8],
) -> Result<Output, Failure> {
    let mut command = Command::new(program);
    command.args(args).current_dir(&dir.dir);
    if dir.ignores_variables {
        for name in GIT_VARIABLES {
            command.env_remove(name);
        }
    }
    command.stdin(if input.is_empty() {
        Stdio::null()
    } else {
        Stdio::piped()
    });
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    command
        // Reading must not write anything, not even to speed up later calls.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_LITERAL_PATHSPECS", "1")
        // Would win over the options that are given here.
        .env_remove("GIT_DIFF_OPTS")
        .env_remove("GIT_EXTERNAL_DIFF")
        .env("LC_ALL", "C");
    let output = command.spawn().and_then(|mut child| {
        if let Some(mut stdin) = child.stdin.take() {
            // A program that stops early says why by itself.
            let _ = stdin.write_all(input);
        }
        child.wait_with_output()
    });
    match output {
        Ok(output) => Ok(Output {
            is_success: output.status.success(),
            stdout: output.stdout,
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(Failure::Missing(program)),
        Err(error) => Err(Failure::Failed(failure(format!(
            "cannot run '{program}': {error}"
        )))),
    }
}

/// Like `call`, for a call that has to succeed.
pub fn run(
    program: &'static str,
    args: &[impl AsRef<OsStr>],
    dir: &Root,
) -> Result<Output, Failure> {
    call(program, args, dir)?.checked(program)
}

impl Output {
    /// Takes the messages of a call that failed as its error.
    pub fn checked(self, program: &str) -> Result<Self, Failure> {
        let output = self;
        if output.is_success {
            return Ok(output);
        }
        // jj says on every call that it recorded something on the side.
        let lines = output.stderr.lines();
        let lines = lines.filter(|line| !line.contains("left uncommitted because"));
        let message = lines.collect::<Vec<_>>().join("\n");
        let message = message.trim();
        let message = ["fatal: ", "error: ", "Error: "]
            .iter()
            .find_map(|label| message.strip_prefix(label))
            .unwrap_or(message);
        Err(Failure::Failed(failure(format!("{program}: {message}"))))
    }
}

/// Splits paths into groups that each fit into one call.
pub fn in_calls<T>(items: &[T], length: impl Fn(&T) -> usize) -> Vec<&[T]> {
    let mut calls = Vec::new();
    let (mut start, mut used) = (0, 0);
    for (index, item) in items.iter().enumerate() {
        let length = length(item);
        if index > start && used + length > MAX_PATHS {
            calls.push(&items[start..index]);
            (start, used) = (index, 0);
        }
        used += length;
    }
    if start < items.len() {
        calls.push(&items[start..]);
    }
    calls
}

#[cfg(unix)]
pub fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    OsStr::from_bytes(bytes).into()
}

/// Both tools print paths in UTF-8, with `/`.
#[cfg(not(unix))]
pub fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    String::from_utf8_lossy(bytes).into_owned().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_converted_between_the_root_and_the_current_directory() {
        let root = std::env::temp_dir().join("no such repository");
        let places = Places::new(&root, &root.join("src/search"));
        for (given, rooted) in [
            ("mod.rs", "src/search/mod.rs"),
            ("./mod.rs", "src/search/mod.rs"),
            ("../lib.rs", "src/lib.rs"),
            ("../../README.md", "README.md"),
            ("../..", ""),
        ] {
            let path = places.rooted(Path::new(given)).unwrap();
            assert_eq!(path, Path::new(rooted), "{given}");
            if !given.starts_with("./") {
                assert_eq!(places.shown(&path), Path::new(given));
            }
        }
        let whole = root.join("a b");
        assert_eq!(places.rooted(&whole).unwrap(), Path::new("a b"));
        assert!(places.rooted(Path::new("../../../x")).is_err());
    }

    #[test]
    fn every_path_is_in_one_call() {
        let lengths = [9_000, 9_000, 9_000, 50_000, 1];
        let calls = in_calls(&lengths, |length| *length);
        assert_eq!(calls, [&[9_000, 9_000][..], &[9_000], &[50_000], &[1]]);
        assert!(in_calls(&[], |length: &usize| *length).is_empty());
    }
}
