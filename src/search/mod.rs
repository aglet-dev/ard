//! Searches a directory tree or one file for a pattern.
//!
//! One thread lists the files in path order, several search them, and the
//! results are taken in that same order. So the output does not depend on
//! timing, and the search ends soon after the last match that is shown: files
//! that sort far behind it are neither read nor listed. The price is that
//! listing uses one thread only, which takes a fraction of the time that
//! reading does.

mod grep_syntax;
mod page;
mod scan;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, mpsc};
use std::thread;

use ignore::{Walk, WalkBuilder};
use regex::{Regex, RegexBuilder};

use crate::budget::Budget;
use crate::config::{Config, Overrides};
use crate::model::{Error, ErrorCode};
use crate::reader::{cannot_read, on_one_line, plural};
use crate::resume::{command_line, operand};

use page::Page;
pub use page::{FileMatches, Line, SearchData, SearchResult};
use scan::{Needle, Scanned};

/// Files handed to a searching thread at a time.
const BATCH: usize = 32;
/// More threads than this get in each other's way when opening files.
const MAX_THREADS: usize = 12;

/// What to search for, and where.
#[derive(Debug, Clone, Default)]
pub struct Query {
    pub pattern: String,
    /// The current directory if `None`.
    pub path: Option<PathBuf>,
    /// Lines shown on each side of a match.
    pub context: usize,
    pub ignore_case: bool,
    /// The pattern is plain text.
    pub fixed: bool,
    /// Matches to pass over, which an earlier search has shown.
    pub skip: usize,
    pub no_ignore: bool,
    pub hidden: bool,
}

/// Fails with `NotFound` if there is no match.
pub fn search(query: &Query, config: &Config) -> Result<SearchResult, Error> {
    let regex = compile(query)?;
    let root = query.path.as_deref().unwrap_or(Path::new("."));
    let kind = fs::metadata(root).map_err(|error| cannot_read(root, &error))?;
    if !kind.is_dir() && !kind.is_file() {
        let error = io::Error::other("it is neither a regular file nor a directory");
        return Err(cannot_read(root, &error));
    }

    let mut page = Page::new(query, config);
    // One match more than is shown tells whether there are any.
    let shown = query.skip.saturating_add(config.max_matches.get());
    let needle = Needle::new(
        regex,
        &query.pattern,
        query.context,
        shown.saturating_add(1),
        Budget::new(config).head_chars(),
    );
    if kind.is_file() {
        match needle.scan(root, &mut Vec::new(), || false) {
            Err(error) => return Err(cannot_read(root, &error)),
            Ok(Scanned::Binary) => {
                return Err(Error::new(
                    ErrorCode::Binary,
                    format!("'{}' is a binary file", root.display()),
                ));
            }
            Ok(Scanned::Text { encoding, lines }) => {
                page.take(root, &encoding, lines);
            }
        }
    } else {
        search_tree(query, root, &needle, &mut page);
    }
    if page.has_matches() {
        return Ok(page.finish());
    }
    Err(nothing_to_show(query, root, &page))
}

fn compile(query: &Query) -> Result<Regex, Error> {
    let pattern = if query.fixed {
        regex::escape(&query.pattern)
    } else {
        query.pattern.clone()
    };
    let build = |pattern: &str| {
        let mut builder = RegexBuilder::new(pattern);
        builder.multi_line(true).case_insensitive(query.ignore_case);
        builder.build()
    };
    build(&pattern).map_err(|error| {
        let text = error.to_string();
        // The library draws the pattern with a mark under the error. The last
        // line says what is wrong.
        let reason = text.lines().last().unwrap_or(&text);
        let reason = reason.strip_prefix("error: ").unwrap_or(reason);
        let mut message = format!(
            "invalid pattern '{}': {reason}\n\
             unlike in grep, ( ) {{ }} | + ? are operators here unless escaped; -F searches for plain text",
            on_one_line(&query.pattern)
        );
        let translated = grep_syntax::from_grep(&query.pattern);
        if translated != query.pattern && build(&translated).is_ok() {
            push_command(&mut message, "what grep would search for", &Query {
                pattern: translated,
                ..query.clone()
            });
        }
        Error::new(ErrorCode::Usage, message)
    })
}

/// Explains why there is nothing to show, and what might help.
fn nothing_to_show(query: &Query, root: &Path, page: &Page) -> Error {
    let matches = page.matches_seen();
    if matches > 0 {
        let count = plural(matches, "matching line");
        let message = format!("cannot skip {}: there are only {count}", query.skip);
        return Error::new(ErrorCode::Usage, message);
    }
    let mut message = format!("no match for '{}'", on_one_line(&query.pattern));
    let mut code = ErrorCode::NotFound;
    if let Some(unreadable) = page.unreadable_note() {
        // As with grep: the match may be in what could not be read.
        code = ErrorCode::Io;
        message = format!("{message}, but {unreadable}");
    }
    if !query.fixed && grep_syntax::looks_like_grep(&query.pattern) {
        let translated = Query {
            pattern: grep_syntax::from_grep(&query.pattern),
            ..query.clone()
        };
        if compile(&translated).is_ok() {
            let label = r"\| \+ \? \{ \} are literal characters here; what grep would search for";
            push_command(&mut message, label, &translated);
        }
    }
    let has_break = query.pattern.contains('\n');
    if has_break || (!query.fixed && query.pattern.replace(r"\\", "").contains(r"\n")) {
        message +=
            "\nthe pattern is matched against one line at a time, so a line break never matches";
    }
    if cfg!(windows) && looks_rewritten(&query.pattern) && std::env::var_os("MSYSTEM").is_some() {
        message += "\nGit Bash turns a leading / of an argument into a Windows path; \
                    start the pattern with [/] instead";
    }
    if !query.no_ignore && ignore_rules_skip_files(query, root, page.files_listed()) {
        let label = "ignore rules left out some files; to search them too";
        push_command(
            &mut message,
            label,
            &Query {
                no_ignore: true,
                ..query.clone()
            },
        );
    }
    Error::new(code, message)
}

/// Whether this looks like the work of Git Bash, which passes `/api/v1` on as
/// `C:/Program Files/Git/api/v1`.
fn looks_rewritten(pattern: &str) -> bool {
    let mut chars = pattern.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.as_str().starts_with(":/")
}

fn push_command(message: &mut String, label: &str, query: &Query) {
    if let Some(command) = command_line(&query.args(&Overrides::default())) {
        *message += &format!("\n{label}: {command}");
    }
}

/// Files in path order: the entries of a directory sorted by name, each
/// directory in the place of its name. Symbolic links are not followed.
///
/// Ignore rules hold as in git, and also outside a repository. Git's own
/// directory never has what a search is meant to find, so asking for hidden
/// files alone does not include it.
fn walk(query: &Query, root: &Path) -> WalkBuilder {
    let mut builder = WalkBuilder::new(root);
    builder
        .standard_filters(!query.no_ignore)
        .hidden(!query.hidden)
        .require_git(false);
    if !query.no_ignore {
        builder.filter_entry(|entry| entry.file_name() != ".git");
    }
    builder
}

/// `None` for an entry that is no regular file.
fn as_file(entry: Result<ignore::DirEntry, ignore::Error>) -> Option<Result<PathBuf, String>> {
    match entry {
        Err(error) => Some(Err(error.to_string())),
        Ok(entry) => {
            let is_file = entry.file_type().is_some_and(|kind| kind.is_file());
            is_file.then(|| Ok(entry.into_path()))
        }
    }
}

fn ignore_rules_skip_files(query: &Query, root: &Path, listed: usize) -> bool {
    if root.is_file() {
        return false;
    }
    let all = Query {
        no_ignore: true,
        ..query.clone()
    };
    let walk = walk(&all, root)
        .filter_entry(|entry| entry.file_name() != ".git")
        .build();
    let files = walk.filter_map(as_file).filter(Result::is_ok);
    files.take(listed.saturating_add(1)).count() > listed
}

/// What became of one file, or of a directory that could not be listed.
enum Outcome {
    Matches(PathBuf, crate::encoding::TextEncoding, Vec<scan::Line>),
    Unreadable(String),
}

/// Batches with a higher number than `last` cannot matter any more.
struct Cutoff(AtomicUsize);

impl Cutoff {
    fn lower(&self, last: usize) {
        self.0.fetch_min(last, Ordering::Relaxed);
    }

    fn excludes(&self, batch: usize) -> bool {
        batch > self.0.load(Ordering::Relaxed)
    }
}

type Batch = (usize, Vec<Result<PathBuf, String>>);

fn search_tree(query: &Query, root: &Path, needle: &Needle, page: &mut Page) {
    let threads = thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let threads = threads.min(MAX_THREADS);
    let cutoff = &Cutoff(AtomicUsize::new(usize::MAX));
    let mut walk = walk(query, root);
    walk.sort_by_file_name(|a, b| a.cmp(b));
    let (to_search, batches) = mpsc::sync_channel::<Batch>(4 * threads);
    let batches = &Mutex::new(batches);
    let (done, outcomes) = mpsc::channel();

    let listed = thread::scope(|scope| {
        let lister = scope.spawn(move || list(walk.build(), to_search, cutoff));
        for _ in 0..threads {
            let done = done.clone();
            let needle = needle.clone();
            scope.spawn(move || {
                let mut buffer = Vec::new();
                // The lock is held while waiting, not while searching.
                let next = || batches.lock().ok()?.recv().ok();
                while let Some((number, files)) = next() {
                    let is_cancelled = || cutoff.excludes(number);
                    let mut found = Vec::new();
                    for file in files {
                        if is_cancelled() {
                            break;
                        }
                        found.extend(search_file(&needle, file, &mut buffer, is_cancelled));
                    }
                    // Nobody listens any more once the page is full.
                    let _ = done.send((number, found));
                }
            });
        }
        drop(done);
        collect(outcomes.into_iter(), cutoff, needle, page);
        lister.join().unwrap_or_default()
    });
    page.set_files_listed(listed);
}

/// Passes the files on in batches and returns their number.
fn list(walk: Walk, to_search: mpsc::SyncSender<Batch>, cutoff: &Cutoff) -> usize {
    let mut files = walk.filter_map(as_file);
    let mut listed = 0;
    for number in 0.. {
        let batch: Vec<_> = files.by_ref().take(BATCH).collect();
        listed += batch.iter().filter(|file| file.is_ok()).count();
        if batch.is_empty() || cutoff.excludes(number) || to_search.send((number, batch)).is_err() {
            break;
        }
    }
    listed
}

fn search_file(
    needle: &Needle,
    file: Result<PathBuf, String>,
    buffer: &mut Vec<u8>,
    is_cancelled: impl Fn() -> bool,
) -> Option<Outcome> {
    let path = match file {
        Ok(path) => path,
        Err(message) => return Some(Outcome::Unreadable(message)),
    };
    match needle.scan(&path, buffer, is_cancelled) {
        Ok(Scanned::Text { encoding, lines }) if !lines.is_empty() => {
            Some(Outcome::Matches(path, encoding, lines))
        }
        Ok(_) => None,
        // Deleted since it was listed.
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => Some(Outcome::Unreadable(format!("{}: {error}", path.display()))),
    }
}

/// Takes the results in the order of the files until the page is full.
fn collect(
    outcomes: impl Iterator<Item = (usize, Vec<Outcome>)>,
    cutoff: &Cutoff,
    needle: &Needle,
    page: &mut Page,
) {
    let mut waiting = BTreeMap::new();
    let mut next = 0;
    let (mut matches, mut last) = (0_usize, 0);
    for (number, found) in outcomes {
        let count = |outcome: &Outcome| match outcome {
            Outcome::Matches(_, _, lines) => lines.iter().filter(|l| l.hit.is_some()).count(),
            Outcome::Unreadable(_) => 0,
        };
        matches += found.iter().map(count).sum::<usize>();
        last = last.max(number);
        waiting.insert(number, found);
        if matches >= needle.max_matches() {
            // Enough was found, though not necessarily what comes first.
            cutoff.lower(last);
        }
        while let Some(found) = waiting.remove(&next) {
            next += 1;
            for outcome in found {
                let has_room = match outcome {
                    Outcome::Matches(path, encoding, lines) => {
                        page.take(shown_path(&path), &encoding, lines)
                    }
                    Outcome::Unreadable(message) => {
                        page.note_unreadable(message);
                        true
                    }
                };
                if !has_room {
                    cutoff.lower(0);
                    return;
                }
            }
        }
    }
}

/// Searching `.` finds `./src/a.rs`, which is written `src/a.rs`.
fn shown_path(path: &Path) -> &Path {
    path.strip_prefix(".").unwrap_or(path)
}

impl Query {
    /// The command line that repeats this search, starting with `ard`.
    fn args(&self, limits: &Overrides) -> Vec<OsString> {
        let mut options: Vec<OsString> = Vec::new();
        let mut flag = |name: &str, is_set: bool| {
            if is_set {
                options.push(name.into());
            }
        };
        flag("-i", self.ignore_case);
        flag("-F", self.fixed);
        flag("--no-ignore", self.no_ignore);
        flag("--hidden", self.hidden);
        let mut option = |name: &str, value: Option<usize>| {
            if let Some(value) = value {
                options.push(name.into());
                options.push(value.to_string().into());
            }
        };
        let some = |limit: Option<NonZeroUsize>| limit.map(NonZeroUsize::get);
        option("-C", (self.context > 0).then_some(self.context));
        option("-m", some(limits.max_matches));
        option("--skip", (self.skip > 0).then_some(self.skip));
        option("--max-chars", some(limits.max_chars));
        option("--max-line-len", some(limits.max_line_len));

        let mut operands: Vec<OsString> = vec![self.pattern.clone().into()];
        operands.extend(self.path.as_deref().map(operand));
        let mut args: Vec<OsString> = vec!["ard".into(), "search".into()];
        if self.pattern.starts_with('-') {
            args.extend(options);
            args.push("--".into());
            args.extend(operands);
        } else {
            args.extend(operands);
            args.extend(options);
        }
        args
    }
}
