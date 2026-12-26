//! Tells which commit last changed each line of a file.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fmt::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::repository::{JjCommit, Repository};
use super::version::{self, Version, to_git};
use super::{Commit, OLDER};
use crate::budget::{Budget, elide_middle};
use crate::config::{Config, Overrides};
use crate::content::Content;
use crate::diff::patch::unquote;
use crate::diff::vcs::{check_not_in_directory, failure, path_from_bytes, usage};
use crate::encoding;
use crate::model::{Envelope, Error};
use crate::places::Place;
use crate::reader::truncation_note;
use crate::reader::{Span, binary, cannot_read, header_path, in_order, line_range, plural};
use crate::resume::{command_line, json_args, operand, push_limits};
use crate::symbol::{self, NotFound, Position};
use crate::syntax;

const MAX_HEADER_NAME: usize = 120;

/// Which lines to look at.
#[derive(Debug)]
pub struct Query {
    /// The path can be a version, as in `HEAD~3:src/a.rs`.
    pub place: Place,
    /// Instead of lines.
    pub name: Option<String>,
    /// Of several symbols with the name, the innermost one that holds the line.
    pub line: Option<usize>,
}

/// The `data` object of `ard blame --json`.
#[derive(Debug, Serialize)]
pub struct BlameData {
    pub vcs: &'static str,
    /// The path as given; bytes that are not Unicode are replaced.
    pub path: String,
    pub total_lines: usize,
    /// The symbol that was asked for.
    pub symbol: Option<Position>,
    /// In the order of the file.
    pub ranges: Vec<Range>,
    /// The commits of these ranges, in the order in which they first come up.
    pub commits: Vec<Commit>,
}

/// Lines in a row that are from the same commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Range {
    pub start: usize,
    pub end: usize,
    /// The name of the commit, or `None` for lines that are not committed yet.
    pub commit: Option<String>,
    /// What the file was called in that commit, if it had another name.
    pub path: Option<String>,
    /// The number of the first line in that commit.
    pub start_then: usize,
}

#[derive(Debug)]
pub struct Blame {
    pub data: BlameData,
    body: String,
    /// What did not fit, with the path as it was given.
    rest: Option<Place>,
}

/// One line as git tells it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Origin {
    line: usize,
    line_then: usize,
    commit: String,
    path: PathBuf,
}

/// What to give to `git blame`.
struct Subject {
    repository: Repository,
    /// `None` for the working tree.
    revision: Option<OsString>,
    path: PathBuf,
    jj: Option<JjCommit>,
}

pub fn blame(query: &Query, config: &Config) -> Result<Blame, NotFound> {
    let given = &query.place.path;
    if let Some(name) = &query.name {
        check_not_in_directory(given.as_os_str(), OsStr::new(name))?;
    }
    let (subject, mut content) = open(given)?;
    let mut position = None;
    let spans = match &query.name {
        Some(name) => {
            if !query.place.spans.is_empty() {
                return Err(usage("give either lines or a name, not both").into());
            }
            let source = syntax::parse_content(given, &mut content)?;
            let command = ["ard".into(), "blame".into(), operand(given)];
            let picked = symbol::pick(&source, given, name, query.line, config);
            let found = picked.map_err(|error| error.of_command(&command))?.symbol;
            let span = Span {
                start: found.start,
                end: Some(found.end),
            };
            position = Some(found);
            vec![span]
        }
        None if query.line.is_some() => {
            return Err(usage("--line selects one of several symbols, so give a name").into());
        }
        None => in_order(&query.place.spans),
    };
    let total_lines = count_lines(given, &mut content)?;
    if let Some(span) = spans.iter().find(|span| span.start > total_lines) {
        let (start, path) = (span.start, given.display());
        let total = plural(total_lines, "line");
        return Err(usage(format!(
            "start line {start} is past the end of '{path}', which has {total}"
        ))
        .into());
    }
    let origins = if total_lines == 0 {
        Vec::new()
    } else {
        subject.origins(&spans, total_lines)?
    };
    let commits = subject.commits(&origins)?;

    let mut budget = Budget::new(config);
    let mut data = BlameData {
        vcs: if subject.jj.is_some() { "jj" } else { "git" },
        path: given.to_string_lossy().into_owned(),
        total_lines,
        symbol: position,
        ranges: Vec::new(),
        commits: Vec::new(),
    };
    let mut body = String::new();
    let mut told = HashSet::new();
    let mut next = None;
    for run in runs(&origins) {
        let origin = &run[0];
        let commit = commits.get(&origin.commit);
        let is_new = commit.is_some() && told.insert((&origin.commit, &origin.path));
        let other_path = (origin.path != subject.path).then(|| {
            let path = subject.repository.places.relative(&origin.path);
            path.to_string_lossy().into_owned()
        });
        let end = run.last().map_or(origin.line, |last| last.line);
        let prefix = format!("{}\t", line_range(origin.line, end));
        let line = match commit {
            None => "not committed yet".to_owned(),
            Some(commit) if !is_new => commit.name.clone(),
            Some(commit) => {
                let mut line = commit.line();
                if let Some(path) = &other_path {
                    let _ = write!(line, " | then in {}", header_path(path));
                }
                if commit.shallow {
                    let _ = write!(line, " | {OLDER}");
                }
                line += commit.unrecorded_note();
                line
            }
        };
        let Some(shown) = budget.admit(prefix.len(), &line) else {
            next = Some(origin.line);
            break;
        };
        let _ = writeln!(body, "{prefix}{shown}");
        data.ranges.push(Range {
            start: origin.line,
            end,
            commit: commit.map(|commit| commit.name.clone()),
            path: other_path,
            start_then: origin.line_then,
        });
        if let Some(commit) = commit.filter(|_| is_new)
            && data.commits.iter().all(|told| told.commit != commit.commit)
        {
            data.commits.push(commit.clone());
        }
    }
    let rest = next.map_or_else(Vec::new, |line| {
        let last = origins.last().map_or(line, |origin| origin.line);
        let spans = if spans.is_empty() {
            vec![Span {
                start: 1,
                end: None,
            }]
        } else {
            spans
        };
        let ahead = spans.into_iter().map(|span| Span {
            start: span.start.max(line),
            end: span.end.map(|end| end.min(last)),
        });
        let is_ahead = |span: &Span| span.end.is_none_or(|end| end >= span.start);
        ahead.filter(is_ahead).collect()
    });
    let rest = (!rest.is_empty()).then(|| Place {
        path: given.clone(),
        spans: rest,
    });
    Ok(Blame { data, body, rest })
}

/// Finds the file, on disk or in a revision, and its repository.
fn open(given: &Path) -> Result<(Subject, Content), Error> {
    let on_disk = Content::on_disk(given);
    if on_disk.is_err()
        && given.symlink_metadata().is_err()
        && let Some(version) = Version::parse(given.as_os_str())
    {
        let missing = on_disk.err();
        let repository = Repository::here()?;
        let located = version::locate(&version, &repository, missing.as_ref())?;
        if located.has_conflict {
            return Err(in_conflict(given));
        }
        let subject = Subject {
            repository,
            revision: Some(located.revision),
            path: located.path,
            jj: located.jj,
        };
        return Ok((subject, Content::memory(located.bytes)));
    }
    let content = on_disk?;
    let repository = Repository::here()?;
    // git blames a link itself, not what it leads to.
    let is_link = given
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_symlink());
    let path = match given.canonicalize() {
        Ok(real) if is_link => repository.places.rooted(&real)?,
        _ => repository.places.rooted(given)?,
    };
    if let Some(inner) = repository.is_elsewhere(&path) {
        return Err(failure(format!(
            "'{}' is in another repository, such as a submodule; run 'ard blame' in '{}'",
            given.display(),
            repository.places.relative(&inner).display()
        )));
    }
    let jj = match repository.has_git {
        true => None,
        false => Some(repository.jj_commit("@")?),
    };
    if let Some(commit) = &jj
        && version::conflicted(&repository, OsStr::new(&commit.id), &path).is_some()
    {
        return Err(in_conflict(given));
    }
    let subject = Subject {
        revision: jj.as_ref().map(|commit| OsString::from(&commit.id)),
        repository,
        path,
        jj,
    };
    Ok((subject, content))
}

fn in_conflict(given: &Path) -> Error {
    failure(format!(
        "'{}' has a conflict there, so its lines are not from one commit each",
        given.display()
    ))
}

/// Counts as `ard read` does. Refuses a binary file.
fn count_lines(path: &Path, content: &mut Content) -> Result<usize, Error> {
    let failed = |error| cannot_read(path, &error);
    let Some(mut encoding) = encoding::sniff(content).map_err(failed)? else {
        return Err(binary(path));
    };
    let (mut breaks, mut is_open) = (0, false);
    loop {
        let decoded = encoding::decode(content, encoding, |text| {
            breaks += text.bytes().filter(|byte| *byte == b'\n').count();
            if let Some(last) = text.bytes().last() {
                is_open = last != b'\n';
            }
        });
        if decoded.map_err(failed)?.is_some() {
            return Ok(breaks + usize::from(is_open));
        }
        encoding = encoding::identify(content).map_err(failed)?;
        (breaks, is_open) = (0, false);
    }
}

impl Subject {
    fn origins(&self, spans: &[Span], total_lines: usize) -> Result<Vec<Origin>, Error> {
        let mut args: Vec<OsString> = ["blame", "--porcelain", "--no-textconv"]
            .map(OsString::from)
            .to_vec();
        for span in spans {
            let end = span.end.unwrap_or(total_lines).min(total_lines);
            args.push(format!("-L{},{end}", span.start).into());
        }
        args.extend(self.revision.clone());
        args.push("--".into());
        args.push(path_from_bytes(&to_git(&self.path)).into());
        let output = match self.repository.run_git(&args) {
            Ok(output) => output,
            Err(error) if error.message.contains("no such path") => {
                let path = self.repository.places.relative(&self.path);
                return Err(failure(format!(
                    "'{}' is not in the last commit, so no line of it has one",
                    path.display()
                )));
            }
            Err(error) => return Err(error),
        };
        parse(&output).ok_or_else(|| failure("git blame printed something unexpected"))
    }

    /// The commits by their full names. Lines that are not committed have none.
    fn commits(&self, origins: &[Origin]) -> Result<HashMap<String, Commit>, Error> {
        let ids: HashSet<&String> = origins.iter().map(|origin| &origin.commit).collect();
        let is_commit = |id: &&String| id.bytes().any(|byte| byte != b'0');
        let ids: Vec<String> = ids.into_iter().filter(is_commit).cloned().collect();
        let mut commits = self.repository.commits_of(&ids)?;
        if self.jj.is_some() {
            self.repository.name_by_jj(&mut commits, None)?;
            self.repository.mark_unrecorded(commits.iter_mut())?;
        }
        let by_id = commits.into_iter();
        Ok(by_id
            .map(|commit| (commit.commit.clone(), commit))
            .collect())
    }
}

/// Takes `git blame --porcelain` apart: for each line, its commit and numbers,
/// then what is new about the commit, then the text after a tab.
fn parse(output: &[u8]) -> Option<Vec<Origin>> {
    let mut origins = Vec::new();
    let mut paths: HashMap<String, PathBuf> = HashMap::new();
    let mut lines = output.split(|byte| *byte == b'\n').peekable();
    while let Some(head) = lines.next() {
        if head.is_empty() && lines.peek().is_none() {
            break;
        }
        let head = std::str::from_utf8(head).ok()?;
        let mut words = head.split(' ');
        let commit = words.next()?.to_owned();
        let line_then = words.next()?.parse().ok()?;
        let line = words.next()?.parse().ok()?;
        loop {
            let field = lines.next()?;
            if field.starts_with(b"\t") {
                break;
            }
            if let Some(path) = field.strip_prefix(b"filename ") {
                paths.insert(commit.clone(), path_from_bytes(&unquote(path)));
            }
        }
        origins.push(Origin {
            line,
            line_then,
            path: paths.get(&commit)?.clone(),
            commit,
        });
    }
    Some(origins)
}

/// Lines in a row that have the same commit and file.
fn runs(origins: &[Origin]) -> impl Iterator<Item = &[Origin]> {
    origins.chunk_by(|a, b| a.line + 1 == b.line && a.commit == b.commit && a.path == b.path)
}

impl Blame {
    /// Text output: header, one line for lines of the same commit in a row, then
    /// a command for the rest. A commit is told where it first comes up.
    pub fn to_text(&self, limits: &Overrides) -> String {
        let data = &self.data;
        let mut out = header_path(&data.path);
        let ranges = &data.ranges;
        let gaps = ranges.windows(2);
        let gaps = gaps.filter(|pair| pair[1].start > pair[0].end + 1).count();
        let _ = match &ranges[..] {
            [] => write!(out, " | empty file"),
            _ if gaps > 0 => write!(
                out,
                " | {} ranges of {}",
                gaps + 1,
                plural(data.total_lines, "line")
            ),
            [first, ..] => {
                let end = ranges.last().map_or(first.end, |last| last.end);
                write!(
                    out,
                    ":{} of {}",
                    line_range(first.start, end),
                    data.total_lines
                )
            }
        };
        if let Some(symbol) = &data.symbol {
            let name = elide_middle(&symbol.name, MAX_HEADER_NAME);
            let _ = write!(out, " | {} {name}", symbol.kind.name());
        }
        let _ = writeln!(out, "{}", truncation_note(self.rest.is_some()));
        out += &self.body;
        if let Some(command) = self.next(limits).and_then(|args| command_line(&args)) {
            let _ = writeln!(out, "next: {command}");
        }
        out
    }

    fn next(&self, limits: &Overrides) -> Option<Vec<OsString>> {
        let rest = self.rest.as_ref()?;
        let mut args = vec!["ard".into(), "blame".into(), rest.to_arg()];
        push_limits(&mut args, limits);
        Some(args)
    }

    pub fn to_envelope(&self, limits: &Overrides) -> Envelope<&BlameData> {
        let envelope = Envelope::success("blame", &self.data);
        match self.next(limits) {
            Some(args) => envelope.truncated(json_args(&args)),
            None => envelope,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_get_the_commit_and_path_that_git_names() {
        let output = b"aa 1 1 2\nauthor A\nfilename old name.rs\n\tfn a() {\naa 2 2\n\t}\n\
            bb 9 3 1\nauthor B\nsummary filename x\nfilename \"q\\\"t.rs\"\n\t\n\
            aa 7 4 1\nfilename other.rs\n\tx\n";
        let origins = parse(output).unwrap();
        let shown: Vec<_> = origins
            .iter()
            .map(|origin| (origin.line, origin.line_then, origin.path.to_str().unwrap()))
            .collect();
        let expected = [
            (1, 1, "old name.rs"),
            (2, 2, "old name.rs"),
            (3, 9, "q\"t.rs"),
            (4, 7, "other.rs"),
        ];
        assert_eq!(shown, expected);
        let lengths: Vec<usize> = runs(&origins).map(<[Origin]>::len).collect();
        assert_eq!(lengths, [2, 1, 1]);
    }
}
