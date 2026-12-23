//! Searches a directory tree or one file for a pattern.
//!
//! One thread lists the files in path order, several search them, and the
//! results are taken in that same order. So the output does not depend on
//! timing. The price is that listing uses one thread only, which takes a
//! fraction of the time that reading does.
//!
//! All files are searched even if only the first matches are shown, because the
//! total tells whether to go on or to search for something narrower. Behind the
//! last match that is shown, matches are only counted.

mod enclosing;
pub mod grep_syntax;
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
use crate::reader::{binary, cannot_read, on_one_line, plural};
use crate::resume::{command_line, operand};

pub use enclosing::{Owner, Part};
use page::Page;
pub use page::{FileMatches, Line, SearchData, SearchResult};
use scan::{Needle, Scanned};

/// Files handed to a searching thread at a time.
const BATCH: usize = 32;
/// More threads than this get in each other's way when opening files.
const MAX_THREADS: usize = 12;
/// Lines next to a match that no function or type of moderate length holds.
const WHOLE_CONTEXT: usize = 3;

/// What to search for, and where.
#[derive(Debug, Clone, Default)]
pub struct Query {
    pub pattern: String,
    /// Searched in this order. The current directory if empty.
    pub paths: Vec<PathBuf>,
    /// Lines shown on each side of a match.
    pub context: usize,
    /// Show the function or type that a match is in. `context` then only
    /// matters where there is none, or where it is long.
    pub whole: bool,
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
    let page = run(query, compile(query)?, config)?;
    if page.has_matches() {
        return Ok(page.finish());
    }
    Err(nothing_to_show(query, config, &page))
}

fn run(query: &Query, regex: Regex, config: &Config) -> Result<Page, Error> {
    let mut page = Page::new(query, config);
    // Context of the last match that is shown ends where the next one begins.
    let mut shown = query.skip.saturating_add(config.max_matches.get());
    if query.whole {
        // The last function shown may hold more matches.
        shown = shown.saturating_add(crate::blocks::LONG);
    }
    let needle = Needle::new(
        regex,
        &query.pattern,
        query.context,
        shown.saturating_add(1),
        Budget::new(config).head_chars(),
    );
    let roots = query.roots();
    for root in &roots {
        match search_root(query, root, &needle, &mut page) {
            // The others can still be searched.
            Err(error) if roots.len() > 1 => page.note_unreadable(error.message),
            done => done?,
        }
    }
    Ok(page)
}

fn search_root(query: &Query, root: &Path, needle: &Needle, page: &mut Page) -> Result<(), Error> {
    let failed = |error| cannot_read(root, &error);
    let kind = fs::metadata(root).map_err(failed)?;
    if kind.is_dir() {
        search_tree(query, root, needle, page);
        return Ok(());
    }
    if !kind.is_file() {
        let error = "it is neither a regular file nor a directory";
        return Err(failed(io::Error::other(error)));
    }
    match needle.scan(root, &mut Vec::new()).map_err(failed)? {
        Scanned::Binary => Err(binary(root)),
        Scanned::Text {
            encoding,
            lines,
            matches,
        } => {
            page.take(root, &encoding, lines, matches);
            Ok(())
        }
    }
}

fn build(query: &Query) -> Result<Regex, regex::Error> {
    let pattern = if query.fixed {
        regex::escape(&query.pattern)
    } else {
        query.pattern.clone()
    };
    let mut builder = RegexBuilder::new(&pattern);
    builder.multi_line(true).case_insensitive(query.ignore_case);
    builder.build()
}

fn compile(query: &Query) -> Result<Regex, Error> {
    build(query).map_err(|error| {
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
        if let Some((translated, _)) = grep_readings(query).into_iter().next() {
            push_command(&mut message, "probably meant", &translated);
        }
        Error::new(ErrorCode::Usage, message)
    })
}

/// Searches for what the pattern may have meant for grep, likely ones first.
fn grep_readings(query: &Query) -> Vec<(Query, Regex)> {
    let readings = grep_syntax::readings(&query.pattern).into_iter();
    let valid = readings.filter_map(|pattern| {
        let query = Query {
            pattern,
            skip: 0,
            ..query.clone()
        };
        let regex = build(&query).ok()?;
        // A `|` with nothing on one side, as in `^\| name \|`, finds every line.
        // So it was meant as a character.
        let finds_all = regex.is_match("") && regex.is_match("\u{1}");
        (!finds_all).then_some((query, regex))
    });
    valid.collect()
}

/// For a pattern without a match: says that it looks written for grep, and
/// which command finds what was probably meant. That is tried first, since the
/// pattern can be read in more than one way.
fn push_grep_hint(message: &mut String, query: &Query, config: &Config) {
    if query.fixed || !grep_syntax::looks_like_grep(&query.pattern) {
        return;
    }
    let readings = grep_readings(query);
    let Some((likely, _)) = readings.first() else {
        return;
    };
    let explanation = if grep_syntax::has_escaped_or(&query.pattern) {
        r"\| is a literal | here, and a plain | means 'or'"
    } else {
        r"\+ \? \{ \} are literal characters here, unlike in grep"
    };
    let likely = on_one_line(&likely.pattern);
    let found = readings.iter().find_map(|(query, regex)| {
        let page = run(query, regex.clone(), config).ok()?;
        (page.total_matches() > 0).then(|| (query, page.total_matches()))
    });
    match found {
        Some((query, matches)) => {
            let count = plural(matches, "matching line");
            push_command(
                message,
                &format!("{explanation}; this finds {count}"),
                query,
            );
        }
        None => *message += &format!("\n{explanation}; '{likely}' has no match either"),
    }
}

/// Explains why there is nothing to show, and what might help.
fn nothing_to_show(query: &Query, config: &Config, page: &Page) -> Error {
    let matches = page.total_matches();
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
    push_grep_hint(&mut message, query, config);
    let has_break = query.pattern.contains('\n');
    if has_break || (!query.fixed && query.pattern.replace(r"\\", "").contains(r"\n")) {
        message +=
            "\nthe pattern is matched against one line at a time, so a line break never matches";
    }
    if cfg!(windows) && looks_rewritten(&query.pattern) && std::env::var_os("MSYSTEM").is_some() {
        message += "\nGit Bash turns a leading / of an argument into a Windows path; \
                    start the pattern with [/] instead";
    }
    if !query.no_ignore && ignore_rules_skip_files(query, page.files_listed()) {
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

fn ignore_rules_skip_files(query: &Query, listed: usize) -> bool {
    let all = Query {
        no_ignore: true,
        ..query.clone()
    };
    let directories = query.roots().into_iter().filter(|root| root.is_dir());
    let files = directories.flat_map(|root| {
        let mut walk = walk(&all, root);
        walk.filter_entry(|entry| entry.file_name() != ".git");
        walk.build().filter_map(as_file).filter(Result::is_ok)
    });
    files.take(listed.saturating_add(1)).count() > listed
}

/// What became of one file, or of a directory that could not be listed.
enum Outcome {
    Matches {
        path: PathBuf,
        encoding: crate::encoding::TextEncoding,
        lines: Vec<scan::Line>,
        count: usize,
    },
    Unreadable(String),
}

/// Matches in batches with a higher number than this are not shown, only
/// counted.
struct Cutoff(AtomicUsize);

impl Cutoff {
    fn lower(&self, last: usize) {
        self.0.fetch_min(last, Ordering::Relaxed);
    }

    fn is_before(&self, batch: usize) -> bool {
        batch > self.0.load(Ordering::Relaxed)
    }
}

type Batch = (usize, Vec<Result<PathBuf, String>>);

fn search_tree(query: &Query, root: &Path, needle: &Needle, page: &mut Page) {
    let threads = thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let threads = threads.min(MAX_THREADS);
    let last = if page.is_full() { 0 } else { usize::MAX };
    let cutoff = &Cutoff(AtomicUsize::new(last));
    let mut walk = walk(query, root);
    walk.sort_by_file_name(|a, b| a.cmp(b));
    let (to_search, batches) = mpsc::sync_channel::<Batch>(4 * threads);
    let batches = &Mutex::new(batches);
    let (done, outcomes) = mpsc::channel();

    let listed = thread::scope(|scope| {
        let lister = scope.spawn(move || list(walk.build(), to_search));
        for _ in 0..threads {
            let done = done.clone();
            let needle = needle.clone();
            let counting = needle.counting();
            scope.spawn(move || {
                let mut buffer = Vec::new();
                // The lock is held while waiting, not while searching.
                let next = || batches.lock().ok()?.recv().ok();
                while let Some((number, files)) = next() {
                    let search = |file| {
                        let only_counts = cutoff.is_before(number);
                        let needle = if only_counts { &counting } else { &needle };
                        search_file(needle, file, &mut buffer)
                    };
                    let found = files.into_iter().filter_map(search).collect();
                    if done.send((number, found)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(done);
        collect(outcomes.into_iter(), cutoff, needle, page);
        lister.join().unwrap_or_default()
    });
    page.add_files_listed(listed);
}

/// Passes the files on in batches and returns their number.
fn list(walk: Walk, to_search: mpsc::SyncSender<Batch>) -> usize {
    let mut files = walk.filter_map(as_file);
    let mut listed = 0;
    for number in 0.. {
        let batch: Vec<_> = files.by_ref().take(BATCH).collect();
        listed += batch.iter().filter(|file| file.is_ok()).count();
        if batch.is_empty() || to_search.send((number, batch)).is_err() {
            break;
        }
    }
    listed
}

fn search_file(
    needle: &Needle,
    file: Result<PathBuf, String>,
    buffer: &mut Vec<u8>,
) -> Option<Outcome> {
    let path = match file {
        Ok(path) => path,
        Err(message) => return Some(Outcome::Unreadable(message)),
    };
    match needle.scan(&path, buffer) {
        Ok(Scanned::Text {
            encoding,
            lines,
            matches: count @ 1..,
        }) => Some(Outcome::Matches {
            path,
            encoding,
            lines,
            count,
        }),
        Ok(_) => None,
        // Deleted since it was listed.
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => Some(Outcome::Unreadable(format!("{}: {error}", path.display()))),
    }
}

/// Takes the results in the order of the files.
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
            Outcome::Matches { count, .. } => *count,
            Outcome::Unreadable(_) => 0,
        };
        matches += found.iter().map(count).sum::<usize>();
        last = last.max(number);
        waiting.insert(number, found);
        if matches >= needle.max_kept() {
            // Enough was found, though not necessarily what comes first.
            cutoff.lower(last);
        }
        while let Some(found) = waiting.remove(&next) {
            next += 1;
            for outcome in found {
                match outcome {
                    Outcome::Matches {
                        path,
                        encoding,
                        lines,
                        count,
                    } => page.take(shown_path(&path), &encoding, lines, count),
                    Outcome::Unreadable(message) => page.note_unreadable(message),
                }
            }
            if page.is_full() {
                cutoff.lower(0);
            }
        }
    }
}

/// Searching `.` finds `./src/a.rs`, which is written `src/a.rs`.
fn shown_path(path: &Path) -> &Path {
    path.strip_prefix(".").unwrap_or(path)
}

impl Query {
    fn roots(&self) -> Vec<&Path> {
        if self.paths.is_empty() {
            return vec![Path::new(".")];
        }
        self.paths.iter().map(PathBuf::as_path).collect()
    }

    /// Whether the output says where lines are missing in between.
    fn has_gaps(&self) -> bool {
        self.whole || self.context > 0
    }

    /// Lines of context if none are asked for.
    pub fn default_context(whole: bool) -> usize {
        if whole { WHOLE_CONTEXT } else { 0 }
    }

    /// The command line that repeats this search, starting with `ard`.
    fn args(&self, limits: &Overrides) -> Vec<OsString> {
        let mut options: Vec<OsString> = Vec::new();
        let mut flag = |name: &str, is_set: bool| {
            if is_set {
                options.push(name.into());
            }
        };
        flag("-W", self.whole);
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
        let is_default = self.context == Self::default_context(self.whole);
        option("-C", (!is_default).then_some(self.context));
        option("-m", some(limits.max_matches));
        option("--skip", (self.skip > 0).then_some(self.skip));
        option("--max-chars", some(limits.max_chars));
        option("--max-line-len", some(limits.max_line_len));

        let mut operands: Vec<OsString> = vec![self.pattern.clone().into()];
        operands.extend(self.paths.iter().map(|path| operand(path)));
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
