//! Lists the commits of a repository, of a file or of a function.

use std::ffi::{OsStr, OsString};
use std::fmt::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::repository::Repository;
use super::version::{self, Version, to_git};
use super::{Commit, FileChange, OLDER};
use crate::budget::{Budget, elide_middle};
use crate::config::{Config, Overrides};
use crate::content::Content;
use crate::diff::jj::{STALE, fileset};
use crate::diff::vcs::{Found, failure, file_and_name, path_from_bytes, usage};
use crate::model::{Envelope, Error};
use crate::reader::{GAP, header_path, on_one_line, plural, truncation_note};
use crate::resume::{command_line, json_args, operand, push_limits};
use crate::symbol::{self, NotFound, Position};
use crate::syntax;

/// Commits that are listed unless a number is given.
pub const DEFAULT_LIMIT: usize = 20;
/// Header and hints share 500 characters.
const MAX_HEADER_TITLE: usize = 100;
/// A file is followed through so many renames in jj.
const MAX_RENAMES: usize = 50;

/// Which commits to list.
#[derive(Debug, Default)]
pub struct Query {
    /// A revision or range of git, then a file and a name in it.
    pub args: Vec<OsString>,
    /// What follows `--`: only a file and a name.
    pub operands: Vec<OsString>,
    /// Revisions of jj.
    pub revisions: Option<String>,
    /// Of several symbols with the name, the innermost one that holds the line.
    pub line: Option<usize>,
    /// Print whole messages and authors.
    pub full: bool,
    /// In jj, take the working copy as it was last recorded.
    pub ignore_working_copy: bool,
    pub limit: Option<usize>,
    /// Commits to pass over.
    pub skip: usize,
}

/// The `data` object of `ard log --json`.
#[derive(Debug, Serialize)]
pub struct LogData {
    pub vcs: &'static str,
    /// Which commits were looked at, as it was given.
    pub revisions: String,
    /// The file or directory as it was given.
    pub path: Option<String>,
    /// Where the symbol is in the newest of these commits.
    pub symbol: Option<Position>,
    /// Commits left out before the first one here.
    pub skipped: usize,
    pub commits: Vec<Entry>,
}

#[derive(Debug, Serialize)]
pub struct Entry {
    #[serde(flatten)]
    pub commit: Commit,
    /// The whole message, if it was asked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// What the file was called then, from the current directory.
    pub path: Option<String>,
    /// `added`, `deleted`, `renamed` or `modified`, if that is known.
    pub status: Option<&'static str>,
    /// Where a renamed file comes from.
    pub old_path: Option<String>,
    /// Characters cut from the end of the subject or the message.
    pub truncated_chars: usize,
}

#[derive(Debug)]
pub struct Log {
    pub data: LogData,
    body: String,
    /// Runs the same command again, without limits of any kind.
    command: Vec<OsString>,
    limit: Option<usize>,
    has_more: bool,
    /// What the budget would have to be for a single message that was cut.
    needed: Option<usize>,
    /// Another name of the file in the first commit here.
    first_path: Option<String>,
}

/// A request in its repository.
struct Resolved {
    repository: Repository,
    vcs: &'static str,
    /// A revision or range of git, or a revset of jj.
    revisions: OsString,
    is_default: bool,
    needs_separator: bool,
    file: Option<PathBuf>,
    name: Option<String>,
}

pub fn log(query: &Query, config: &Config) -> Result<Log, NotFound> {
    list(query, config).map_err(|mut failed| {
        if failed.error.message.starts_with(STALE) {
            failed.error.message +=
                "; or list what jj knows without that, with --ignore-working-copy";
        }
        failed
    })
}

fn list(query: &Query, config: &Config) -> Result<Log, NotFound> {
    let resolved = resolve(query)?;
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT);
    let command = resolved.command(query);
    let target = match &resolved.file {
        Some(file) => Some(resolved.repository.places.rooted(file)?),
        None => None,
    };
    let target = target.filter(|path| !path.as_os_str().is_empty());
    let mut symbol = None;
    let wanted = Wanted {
        skip: query.skip,
        count: limit.saturating_add(1),
    };
    let mut commits = match (&resolved.name, &target) {
        (Some(name), Some(path)) => {
            let (position, commits) =
                resolved.of_symbol(path, name, query.line, wanted, &command, config)?;
            symbol = Some(position);
            commits
        }
        (Some(_), None) => return Err(usage("a name can only be looked for in a file").into()),
        _ if resolved.vcs == "git" => resolved.of_git(target.as_deref(), wanted)?,
        _ => resolved.of_jj(target.as_deref(), wanted)?,
    };
    if let Some(path) = &target
        && commits.is_empty()
        && query.skip == 0
    {
        resolved.check_exists(path)?;
    }
    let mut has_more = commits.len() > limit;
    commits.truncate(limit);
    if commits.is_empty() && query.skip > 0 {
        let skip = query.skip;
        return Err(usage(format!("cannot skip {skip}: there are no more commits")).into());
    }

    let first = commits.first().and_then(|(_, change)| change.as_ref());
    let first_path = first
        .filter(|change| Some(&change.path) != target.as_ref())
        .map(|change| resolved.shown(&change.path));
    let mut page = Page::new(query.full, config);
    let listed = commits.iter_mut().map(|(commit, _)| commit);
    match resolved.vcs {
        "jj" => resolved.repository.mark_unrecorded(listed)?,
        _ => resolved.repository.add_changes(listed),
    }
    let total = commits.len();
    let mut entries = Vec::new();
    for (commit, change) in commits {
        let Some(entry) = page.add(&resolved, commit, change, target.is_some()) else {
            break;
        };
        entries.push(entry);
        if page.needed.is_some() {
            break;
        }
    }
    has_more |= entries.len() < total;
    let position = symbol;
    Ok(Log {
        data: LogData {
            vcs: resolved.vcs,
            revisions: on_one_line(&resolved.revisions.to_string_lossy()),
            path: resolved
                .file
                .as_ref()
                .map(|file| file.to_string_lossy().into_owned()),
            symbol: position,
            skipped: query.skip,
            commits: entries,
        },
        body: page.body,
        command,
        limit: query.limit,
        has_more,
        needed: page.needed,
        first_path,
    })
}

fn resolve(query: &Query) -> Result<Resolved, Error> {
    let mut repository = Repository::new(Found::for_args(&query.args, &query.operands)?);
    repository.ignores_working_copy = query.ignore_working_copy;
    let mut args = &query.args[..];
    let mut is_default = true;
    if let Some(first) = args.first()
        && !repository.places.is_on_disk(first)
        && let Some(version) = Version::parse(first)
        && !version.revision.is_empty()
    {
        let mut command: Vec<OsString> = vec!["ard".into(), "log".into()];
        command.extend((!repository.has_git).then(|| "-r".into()));
        command.extend([version.revision, version.file.into()]);
        return Err(usage(format!(
            "'{}' is one version of a file; for the commits up to it, write '{}'",
            first.display(),
            command_line(&command).unwrap_or_default()
        )));
    }
    let (vcs, revisions) = match &query.revisions {
        Some(_) if !repository.has_jj => {
            return Err(usage(
                "-r takes revisions of jj, and this is a git repository; write 'ard log A' or \
                 'ard log A..B'",
            ));
        }
        Some(revisions) => {
            is_default = false;
            ("jj", revisions.into())
        }
        None if !repository.has_git => ("jj", "::@".into()),
        None => {
            let mut revisions = OsString::from("HEAD");
            if let [first, after @ ..] = args
                && !repository.git_objects(first)?.is_empty()
            {
                if repository.places.is_on_disk(first) {
                    let command = ["ard".into(), "log".into(), "--".into(), first.clone()];
                    return Err(usage(format!(
                        "'{0}' is both a revision and a file; for the file, use '{1}'; for the \
                         revision, name it in full, such as 'refs/heads/{0}'",
                        first.display(),
                        command_line(&command).unwrap_or_default()
                    )));
                }
                is_default = false;
                revisions = first.clone();
                args = after;
            }
            ("git", revisions)
        }
    };
    let (file, name) = file_and_name(args.iter().chain(&query.operands))?;
    Ok(Resolved {
        repository,
        vcs,
        revisions,
        is_default,
        needs_separator: !query.operands.is_empty(),
        file,
        name,
    })
}

/// Which part of the list is needed.
#[derive(Clone, Copy)]
struct Wanted {
    skip: usize,
    count: usize,
}

type Changed = (Commit, Option<FileChange>);

impl Resolved {
    /// The command without a page and without limits.
    fn command(&self, query: &Query) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec!["ard".into(), "log".into()];
        if query.full {
            args.push("--full".into());
        }
        if query.ignore_working_copy && self.vcs == "jj" {
            args.push("--ignore-working-copy".into());
        }
        if let Some(line) = query.line {
            args.extend(["--line".into(), line.to_string().into()]);
        }
        if let Some(revisions) = &query.revisions {
            args.extend(["-r".into(), revisions.into()]);
        } else if !self.is_default {
            args.push(self.revisions.clone());
        }
        args.extend(self.file_args());
        args
    }

    fn file_args(&self) -> Vec<OsString> {
        let mut args = Vec::new();
        if let Some(file) = &self.file {
            if self.needs_separator {
                args.push("--".into());
            }
            args.push(operand(file));
        }
        if let Some(name) = &self.name {
            args.push(name.into());
        }
        args
    }

    fn shown(&self, path: &Path) -> String {
        let path = self.repository.places.shown(path);
        path.to_string_lossy().into_owned()
    }

    /// The commit at the end of what is looked at, as a revision of git.
    fn newest(&self) -> Result<OsString, Error> {
        if self.vcs == "jj" {
            let revset = format!("heads({})", self.revisions.display());
            return Ok(self.repository.jj_commit(&revset)?.id.into());
        }
        let objects = self.repository.git_objects(&self.revisions)?;
        let mut ends = objects.iter().filter(|id| !id.starts_with('^'));
        match (ends.next(), ends.next()) {
            (Some(end), None) => {
                let range = self
                    .revisions
                    .to_str()
                    .and_then(|text| text.split_once(".."));
                Ok(match range {
                    None => self.revisions.clone(),
                    Some((_, "")) => "HEAD".into(),
                    Some((_, to)) if !to.starts_with('.') => to.into(),
                    Some(_) => end.into(),
                })
            }
            (None, _) if self.is_default => Err(failure("there are no commits yet")),
            _ => Err(usage(format!(
                "'{}' ends in several commits, and a function is followed from one",
                self.revisions.display()
            ))),
        }
    }

    fn of_git(&self, path: Option<&Path>, wanted: Wanted) -> Result<Vec<Changed>, Error> {
        if self.is_default && self.repository.git_objects(OsStr::new("HEAD"))?.is_empty() {
            return Ok(Vec::new());
        }
        let is_file = path.is_some_and(|path| self.is_file(path));
        let (mut args, skip) = if is_file {
            (wanted.options_to_follow(), wanted.skip)
        } else {
            (wanted.options(), 0)
        };
        if is_file {
            args.extend(["--follow", "--find-renames", "--name-status"].map(OsString::from));
        }
        args.push(self.revisions.clone());
        args.push("--".into());
        args.extend(path.map(|path| path_from_bytes(&to_git(path)).into()));
        let commits = self.repository.commits(&args, &[])?;
        Ok(commits
            .into_iter()
            .skip(skip)
            .map(|commit| {
                let change = FileChange::from_status(&commit.rest).filter(|_| is_file);
                // A directory that is gone cannot be told from a file.
                let is_below = |change: &FileChange| {
                    path.is_some_and(|path| change.path != path && change.path.starts_with(path))
                };
                (commit, change.filter(|change| !is_below(change)))
            })
            .collect())
    }

    /// Whether to follow renames, which git does for one file only.
    fn is_file(&self, path: &Path) -> bool {
        match self.repository.places.on_disk(path).symlink_metadata() {
            Ok(metadata) => !metadata.is_dir(),
            Err(_) => !self.repository.is_directory(&self.revisions, path),
        }
    }

    fn of_jj(&self, path: Option<&Path>, wanted: Wanted) -> Result<Vec<Changed>, Error> {
        let total = wanted.skip.saturating_add(wanted.count);
        let mut revset = format!("({}) ~ root()", self.revisions.display());
        let mut path = path.map(Path::to_owned);
        let is_file = path.as_ref().is_some_and(|path| {
            let on_disk = self.repository.places.on_disk(path);
            !on_disk.is_dir()
        });
        let mut found: Vec<Changed> = Vec::new();
        for _ in 0..MAX_RENAMES {
            let left = total - found.len();
            found.extend(self.jj_page(&revset, path.as_deref(), is_file, left)?);
            // Any other change has the file under the same name before it.
            let Some((commit, Some(change))) = found
                .last()
                .filter(|_| is_file && found.len() < total)
                .filter(|(_, change)| change.as_ref().is_some_and(|change| change.status == b'R'))
            else {
                break;
            };
            revset = format!("({revset}) & ::({}-)", commit.commit);
            path = Some(change.old_path.clone());
        }
        Ok(found.into_iter().skip(wanted.skip).collect())
    }

    fn jj_page(
        &self,
        revset: &str,
        path: Option<&Path>,
        is_file: bool,
        count: usize,
    ) -> Result<Vec<Changed>, Error> {
        let mut template = format!(
            "\"\\0//\\0\" ++ commit_id ++ \"\\0\" ++ {} ++ \"\\0\" \
             ++ author.timestamp().format(\"%Y-%m-%d\") ++ \"\\0\" ++ author.name() ++ \"\\0\" \
             ++ parents.map(|parent| parent.commit_id()).join(\" \") ++ \"\\0\" \
             ++ description ++ \"\\0\"",
            Repository::name_template()
        );
        let fileset = match path {
            Some(path) => Some(fileset("root", path)?),
            None => None,
        };
        if let Some(fileset) = fileset.as_ref().filter(|_| is_file) {
            let quoted = fileset.replace('\\', "\\\\").replace('"', "\\\"");
            template += &format!(
                " ++ self.diff(\"{quoted}\").files().map(|file| file.status_char() ++ \"\\0\" \
                 ++ if(file.status() == \"renamed\" || file.status() == \"copied\", \
                 file.source().path() ++ \"\\0\") ++ file.path() ++ \"\\0\").join(\"\")"
            );
        }
        let limit = format!("--limit={count}");
        let mut args = vec![
            "log",
            "--no-graph",
            "-r",
            revset,
            &limit,
            "-T",
            &template,
            "--",
        ];
        args.extend(fileset.as_deref());
        let output = self.repository.jj(&args)?;
        let commits = Commit::parse_all(&output, &self.repository.shallow())?;
        let of = |commit: Commit| {
            let change = FileChange::from_status(&commit.rest);
            (commit, change)
        };
        Ok(commits.into_iter().map(of).collect())
    }

    /// The commits that changed the lines of a symbol.
    fn of_symbol(
        &self,
        path: &Path,
        name: &str,
        line: Option<usize>,
        wanted: Wanted,
        command: &[OsString],
        config: &Config,
    ) -> Result<(Position, Vec<Changed>), NotFound> {
        let newest = self.newest()?;
        let shown = match self.vcs {
            "jj" => newest
                .to_string_lossy()
                .chars()
                .take(12)
                .collect::<String>()
                .into(),
            _ => newest.clone(),
        };
        let file = version::from_here(&self.repository, path);
        let version = Version {
            revision: shown,
            file,
        };
        let shown = version.to_path();
        let located = version::locate(&version, &self.repository, None)?;
        let mut content = Content::memory(located.bytes);
        let source = syntax::parse_content(&shown, &mut content)?;
        // The name comes last, and is given with what is chosen.
        let before = &command[..command.len() - 1];
        let picked = symbol::pick(&source, &shown, name, line, config);
        let position = picked.map_err(|error| error.of_command(before))?.symbol;

        let mut lines = OsString::from(format!("-L{},{}:", position.start, position.end));
        lines.push(path_from_bytes(&to_git(path)));
        let mut args = wanted.options_to_follow();
        args.extend(
            [
                "--find-renames",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                "--unified=0",
            ]
            .map(OsString::from),
        );
        args.push(lines);
        if self.vcs == "git" {
            args.push(self.revisions.clone());
        } else {
            args.push(newest);
            // Nothing below these is in the revset.
            let below = format!("roots({})- ~ root()", self.revisions.display());
            let below = self.repository.jj_commits(&below)?;
            args.extend(below.iter().map(|commit| format!("^{}", commit.id).into()));
        }
        let mut commits = self.repository.commits(&args, &[])?;
        if self.vcs == "jj" {
            let revisions = self.revisions.to_string_lossy();
            self.repository.name_by_jj(&mut commits, Some(&revisions))?;
        }
        let of = |commit: Commit| {
            let change = FileChange::from_patch(&commit.rest);
            (commit, change)
        };
        Ok((
            position,
            commits.into_iter().map(of).skip(wanted.skip).collect(),
        ))
    }

    /// Whether an empty list is an answer, or the path a mistake.
    fn check_exists(&self, path: &Path) -> Result<(), Error> {
        let given = self.shown(path);
        let on_disk = self.repository.places.on_disk(path);
        if on_disk.symlink_metadata().is_ok() {
            return Ok(());
        }
        let hint = match self.vcs {
            "git" => "it is no revision either",
            _ => "give revisions of jj with -r",
        };
        Err(failure(format!(
            "'{given}' does not exist, and no commit has it; {hint}"
        )))
    }
}

impl Wanted {
    fn options(self) -> Vec<OsString> {
        vec![
            format!("--max-count={}", self.count).into(),
            format!("--skip={}", self.skip).into(),
        ]
    }

    /// For following a file: git misses renames in the commits that it skips.
    /// `skip` has to be left out of the result.
    fn options_to_follow(self) -> Vec<OsString> {
        let count = self.skip.saturating_add(self.count);
        vec![format!("--max-count={count}").into()]
    }
}

/// Fills the budget commit by commit.
struct Page {
    full: bool,
    budget: Budget,
    body: String,
    needed: Option<usize>,
}

impl Page {
    fn new(full: bool, config: &Config) -> Self {
        Self {
            full,
            budget: Budget::new(config),
            body: String::new(),
            needed: None,
        }
    }

    /// `None` if the commit does not fit. A message that would not fit even by
    /// itself is cut.
    fn add(
        &mut self,
        resolved: &Resolved,
        commit: Commit,
        change: Option<FileChange>,
        has_file: bool,
    ) -> Option<Entry> {
        let status = change.as_ref().and_then(|change| match change.status {
            b'A' => Some("added"),
            b'D' => Some("deleted"),
            b'R' => Some("renamed"),
            b'M' | b'T' => Some("modified"),
            _ => None,
        });
        let old_path = change.as_ref().filter(|_| status == Some("renamed"));
        let old_path = old_path.map(|change| resolved.shown(&change.old_path));
        let mut note = match (status, &old_path) {
            (Some("renamed"), Some(old)) => format!(" | renamed from {}", header_path(old)),
            (Some(status @ ("added" | "deleted")), _) if !commit.shallow => format!(" | {status}"),
            _ => String::new(),
        };
        if commit.shallow {
            note = match has_file {
                true => format!(" | {OLDER}"),
                false => " | older ones are not in this shallow clone".to_owned(),
            };
        }
        note += commit.unrecorded_note();
        let mut truncated_chars = 0;
        let mut message = None;
        if self.full {
            let text = commit.message();
            truncated_chars = self.add_full(&commit, &text, &note)?;
            message = Some(
                text.chars()
                    .take(text.chars().count() - truncated_chars)
                    .collect(),
            );
        } else {
            let line = commit.line();
            let shown = self.budget.admit(note.chars().count(), &line)?;
            truncated_chars += shown.truncated_chars;
            let _ = writeln!(self.body, "{shown}{note}");
        }
        Some(Entry {
            message,
            path: change.map(|change| resolved.shown(&change.path)),
            status,
            old_path,
            truncated_chars,
            commit,
        })
    }

    /// Returns how much of the message was cut.
    fn add_full(&mut self, commit: &Commit, message: &str, note: &str) -> Option<usize> {
        let is_first = self.body.is_empty();
        let mut out = String::new();
        let mut budget = self.budget.clone();
        if !is_first {
            let _ = writeln!(out, "{}", budget.admit(0, GAP)?);
        }
        let head = format!("{} {}{note}", commit.head(), commit.author);
        let _ = writeln!(out, "{}", budget.admit(0, &head)?);
        let mut cut = 0;
        for line in message.lines() {
            match budget.admit(0, line) {
                Some(shown) if cut == 0 => {
                    cut = shown.truncated_chars;
                    let _ = writeln!(out, "{shown}");
                }
                Some(_) => cut += line.chars().count() + 1,
                None if is_first => cut += line.chars().count() + 1,
                None => return None,
            }
        }
        if cut > 0 {
            self.needed = Some(out.chars().count() + message.chars().count() + 200);
        }
        self.budget = budget;
        self.body += &out;
        Some(cut)
    }
}

impl Log {
    /// Text output: header, one line per commit, then a command for the rest.
    pub fn to_text(&self, limits: &Overrides) -> String {
        let data = &self.data;
        let title = data.path.as_deref().map_or_else(
            || elide_middle(&data.revisions, MAX_HEADER_TITLE).into_owned(),
            header_path,
        );
        let count = data.commits.len();
        let range = match count {
            0 => "no commits".to_owned(),
            _ if data.skipped == 0 && !self.has_more => plural(count, "commit"),
            1 => format!("commit {}", data.skipped + 1),
            _ => format!("commits {}-{}", data.skipped + 1, data.skipped + count),
        };
        let mut out = title;
        if data.path.is_some() && !matches!(data.revisions.as_str(), "HEAD" | "::@") {
            let _ = write!(
                out,
                " | in {}",
                elide_middle(&data.revisions, MAX_HEADER_TITLE)
            );
        }
        if let Some(symbol) = &data.symbol {
            let name = elide_middle(&symbol.name, MAX_HEADER_TITLE);
            let _ = write!(out, " | {} {name}", symbol.kind.name());
        }
        if let Some(path) = &self.first_path {
            let _ = write!(out, " | then called {}", header_path(path));
        }
        let is_truncated = self.has_more || self.needed.is_some();
        let _ = writeln!(out, " | {range}{}", truncation_note(is_truncated));
        out += &self.body;
        if let Some(command) = self.whole_message().and_then(|args| command_line(&args)) {
            let _ = writeln!(out, "whole message: {command}");
        }
        if let Some(command) = self.next(limits).and_then(|args| command_line(&args)) {
            let _ = writeln!(out, "next: {command}");
        }
        out
    }

    /// Puts options right after the name of the command.
    fn with_options(&self, options: Vec<OsString>) -> Vec<OsString> {
        let (name, rest) = self.command.split_at(2);
        [name, &options, rest].concat()
    }

    fn next(&self, limits: &Overrides) -> Option<Vec<OsString>> {
        if !self.has_more {
            return None;
        }
        let skip = self.data.skipped + self.data.commits.len();
        let mut options = vec!["--skip".into(), skip.to_string().into()];
        if let Some(limit) = self.limit {
            options.extend(["-n".into(), limit.to_string().into()]);
        }
        push_limits(&mut options, limits);
        Some(self.with_options(options))
    }

    fn whole_message(&self) -> Option<Vec<OsString>> {
        let needed = self.needed?.to_string();
        let skip = self.data.skipped + self.data.commits.len() - 1;
        let mut options: Vec<OsString> = Vec::new();
        if skip > 0 {
            options.extend(["--skip".into(), skip.to_string().into()]);
        }
        let limits = ["-n", "1", "--max-chars", &needed, "--max-line-len", &needed];
        options.extend(limits.map(OsString::from));
        Some(self.with_options(options))
    }

    pub fn to_envelope(&self, limits: &Overrides) -> Envelope<&LogData> {
        let envelope = Envelope::success("log", &self.data);
        match self.next(limits).or_else(|| self.whole_message()) {
            Some(args) => envelope.truncated(json_args(&args)),
            None => envelope,
        }
    }
}
