//! Searches a directory tree, one file or standard input for a pattern.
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
mod files;
mod globs;
pub mod grep_syntax;
mod page;
mod piped;
mod scan;
mod tally;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use ignore::{Walk, WalkBuilder};
use regex::{Regex, RegexBuilder};

use crate::budget::Budget;
use crate::config::{Config, Overrides};
use crate::digest;
use crate::feeder::Unread;
use crate::files::{Filter, MAX_THREADS, shown_path};
use crate::model::{Error, ErrorCode};
use crate::reader::{binary, cannot_read, on_one_line, plural};
use crate::resume::{command_line, operand};

pub(crate) use enclosing::{Around, around};
pub use enclosing::{Owner, Part};
use files::Files;
pub use files::{FileCount, FilesData, FilesResult, Listing};
pub use globs::Globs;
use page::Page;
pub use page::{FileMatches, Line, SearchData, SearchResult};
pub use piped::{Piped, STDIN, is_stdin};
use scan::{Needle, Scanned};
use tally::{Found, Tally};

/// Files handed to a searching thread at a time.
const BATCH: usize = 32;
/// Lines next to a match that no function or type of moderate length holds.
const WHOLE_CONTEXT: usize = 3;

/// What to search for, and where.
#[derive(Debug, Clone, Default)]
pub struct Query {
    pub pattern: String,
    /// Searched in this order. The current directory if empty. `-` is standard
    /// input, and never a file of that name.
    pub paths: Vec<PathBuf>,
    /// Limits which files in directories are searched.
    pub globs: Globs,
    /// `list` needs to know what to print of each file. `search`, which prints
    /// lines, does not look at this.
    pub listing: Option<Listing>,
    /// Lines shown before a match.
    pub before: usize,
    /// Lines shown after a match.
    pub after: usize,
    /// Show the function or type that a match is in. `before` and `after` then
    /// only matter where there is none, or where it is long.
    pub whole: bool,
    /// Show only what the pattern matches of each line. There is no context.
    pub only_matching: bool,
    pub ignore_case: bool,
    /// The pattern is plain text.
    pub fixed: bool,
    /// A match must not go on as part of a longer word.
    pub words: bool,
    /// The pattern has to match a whole line.
    pub whole_line: bool,
    /// Look for the lines that the pattern does not match.
    pub invert: bool,
    /// Matches to pass over, which an earlier search has shown; files with a
    /// match in `list`.
    pub skip: usize,
    pub no_ignore: bool,
    pub hidden: bool,
    /// Enter directories and read files that symbolic links lead to.
    pub follow: bool,
    /// How far to go down: 1 for the files right in a directory.
    pub max_depth: Option<usize>,
    /// Standard input that is not searched though no path was given. The output
    /// says so.
    pub unread: Option<Unread>,
    /// What standard input holds, once a search has read it.
    pub piped: Option<Arc<Piped>>,
}

/// Fails with `NotFound` if there is no match.
pub fn search(query: &Query, config: &Config) -> Result<SearchResult, Error> {
    let query = query.without_unused();
    let regex = compile(&query)?;
    let wanted = Page::new(&query, config).wanted();
    let query = &query.with_stdin(&regex, wanted, false, config);
    check_negated(query, config)?;
    let mut page = Page::new(query, config);
    run(query, regex, config, &mut page)?;
    if page.has_matches() {
        return Ok(page.finish());
    }
    Err(nothing_to_show(query, config, page.tally()))
}

/// Lists the files with a match, or those without, at most `limit` of them.
/// Fails with `NotFound` if there is none.
pub fn list(
    query: &Query,
    limit: Option<NonZeroUsize>,
    config: &Config,
) -> Result<FilesResult, Error> {
    let regex = compile(query)?;
    let query = &query.with_stdin(&regex, 0, false, config);
    check_negated(query, config)?;
    let mut files = Files::new(query, limit, config);
    run(query, regex, config, &mut files)?;
    if !files.is_empty() {
        return Ok(files.finish());
    }
    Err(nothing_to_show(query, config, files.tally()))
}

/// Whether something matches, for when only the exit code is asked for. Fails
/// if the pattern would match in grep, since a plain no would mislead.
pub fn is_found(query: &Query, config: &Config) -> Result<bool, Error> {
    let regex = compile(query)?;
    let query = &query.with_stdin(&regex, 0, true, config);
    check_negated(query, config)?;
    let mut tally = Tally::default();
    run(query, regex, config, &mut tally)?;
    if tally.matches > 0 {
        return Ok(true);
    }
    let mut message = format!("no match for '{}'", on_one_line(&query.pattern));
    if let Some(unreadable) = tally.unreadable_note() {
        return Err(Error::new(
            ErrorCode::Io,
            format!("{message}, but {unreadable}"),
        ));
    }
    if push_grep_hint(&mut message, query, config) {
        return Err(Error::new(ErrorCode::Usage, message));
    }
    Ok(false)
}

/// `wanted` is the number of matching lines to keep.
fn needle(query: &Query, regex: Regex, wanted: usize, config: &Config) -> Needle {
    Needle {
        before: query.before,
        after: query.after,
        invert: query.invert,
        lacking: query.listing == Some(Listing::Lacking),
        pieces: query.only_matching.then_some(config.max_chars.get()),
        max_kept: wanted,
        max_chars: Budget::new(config).head_chars(),
        ..Needle::new(regex, &query.pattern)
    }
}

fn run(query: &Query, regex: Regex, config: &Config, found: &mut impl Found) -> Result<(), Error> {
    let needle = needle(query, regex, found.wanted(), config);
    let roots = query.roots();
    for root in &roots {
        match search_root(query, root, &needle, found) {
            // The others can still be searched.
            Err(error) if roots.len() > 1 => found.tally().note_unreadable(error.message),
            done => done?,
        }
    }
    Ok(())
}

/// Matching lines, and files that have one.
fn count(query: &Query, regex: Regex, config: &Config) -> Option<(usize, usize)> {
    let mut tally = Tally::default();
    run(query, regex, config, &mut tally).ok()?;
    (tally.matches > 0).then_some((tally.matches, tally.files))
}

fn search_root(
    query: &Query,
    root: &Path,
    needle: &Needle,
    found: &mut impl Found,
) -> Result<(), Error> {
    if is_stdin(root) {
        return take_stdin(query, root, found);
    }
    let failed = |error| cannot_read(root, &error);
    let kind = fs::metadata(root).map_err(|error| {
        let mut error = failed(error);
        if let Some(instead) = query.with_glob_for(root) {
            push_command(&mut error.message, "for a glob, use -g", &instead);
        }
        error
    })?;
    if kind.is_dir() {
        search_tree(query, root, needle, found);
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
            found.take(root, &encoding, lines, matches);
            Ok(())
        }
    }
}

/// Takes what was found when standard input was read, for this pattern or for
/// another one that it may have meant.
fn take_stdin(query: &Query, root: &Path, found: &mut impl Found) -> Result<(), Error> {
    let Some(piped) = &query.piped else {
        return Err(Error::new(ErrorCode::Io, "standard input was not read"));
    };
    let (encoding, lines, matches) = piped.found.as_ref().map_err(Clone::clone)?;
    let mut others = piped.others.iter();
    match others.find(|(pattern, _)| *pattern == query.pattern) {
        Some((_, count)) if !query.is_negated() => found.take(root, encoding, Vec::new(), *count),
        _ => found.take(root, encoding, lines.clone(), *matches),
    }
    Ok(())
}

fn build(query: &Query) -> Result<Regex, regex::Error> {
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
    // By itself first, as `a)(b` would become valid inside of a group.
    let regex = build(&pattern)?;
    if query.whole_line {
        build(&format!("^(?:{pattern})$"))
    } else if query.words {
        build(&format!(r"\b{{start-half}}(?:{pattern})\b{{end-half}}"))
    } else {
        Ok(regex)
    }
}

fn compile(query: &Query) -> Result<Regex, Error> {
    build(query).map_err(|error| {
        let text = error.to_string();
        // The library draws the pattern with a mark under the error. The last
        // line says what is wrong.
        let reason = text.lines().last().unwrap_or(&text);
        let reason = reason.strip_prefix("error: ").unwrap_or(reason);
        if reason.starts_with("look-around") || reason.starts_with("backreferences") {
            let mut message = format!(
                "invalid pattern '{}': {reason}",
                on_one_line(&query.pattern)
            );
            if let Some(command) = command_line(&query.grep_args()) {
                message += &format!("\nGNU grep has it: {}{command}", query.pipe());
            }
            return Error::new(ErrorCode::Usage, message);
        }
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

/// One regular expression that finds what any of the patterns does.
pub fn any_of(patterns: &[String], fixed: bool) -> String {
    let parts = patterns.iter().map(|pattern| {
        if fixed {
            regex::escape(pattern)
        } else if pattern.contains("(?") {
            // Flags such as `(?i)` must not reach the others.
            format!("(?:{pattern})")
        } else {
            pattern.clone()
        }
    });
    parts.collect::<Vec<_>>().join("|")
}

/// Whether a pattern asks for an uppercase letter. Those in `\S` or `\pL` and
/// in the name of a group do not count.
pub fn has_uppercase(pattern: &str, fixed: bool) -> bool {
    if fixed {
        return pattern.contains(char::is_uppercase);
    }
    let mut chars = pattern.chars().peekable();
    let mut before = ' ';
    while let Some(c) = chars.next() {
        let is_name = (before == '(' && c == '?') && chars.clone().find(|c| *c != 'P') == Some('<');
        if is_name {
            chars.by_ref().find(|c| *c == '>');
        } else if c == '\\' {
            let class = chars.next();
            if matches!(class, Some('p' | 'P' | 'x' | 'u' | 'U' | 'b'))
                && chars.peek() == Some(&'{')
            {
                chars.by_ref().find(|c| *c == '}');
            } else if matches!(class, Some('p' | 'P')) {
                chars.next();
            }
        } else if c.is_uppercase() {
            return true;
        }
        before = c;
    }
    false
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

/// `a\|b` is no error here, but finds a `|`. If the lines or files without a
/// match are asked for, that leaves out nothing and does not show. So this
/// fails if the pattern matches nothing at all, but would in grep.
fn check_negated(query: &Query, config: &Config) -> Result<(), Error> {
    if !query.is_negated() || query.fixed || !grep_syntax::looks_like_grep(&query.pattern) {
        return Ok(());
    }
    let plain = query.not_negated();
    let finds = |query: &Query| count(query, build(query).ok()?, config);
    if finds(&plain).is_some() {
        return Ok(());
    }
    let readings = grep_readings(&plain).into_iter();
    let Some((reading, _)) = readings
        .into_iter()
        .find(|(query, _)| finds(query).is_some())
    else {
        return Ok(());
    };
    let mut message = format!(
        "nothing matches '{}', so there is nothing to leave out",
        on_one_line(&query.pattern)
    );
    let meant = Query {
        pattern: reading.pattern,
        ..query.clone()
    };
    let label = format!("{}; probably meant", grep_explanation(&query.pattern));
    push_command(&mut message, &label, &meant);
    Err(Error::new(ErrorCode::Usage, message))
}

fn grep_explanation(pattern: &str) -> &'static str {
    if grep_syntax::has_escaped_or(pattern) {
        r"\| is a literal | here, and a plain | means 'or'"
    } else {
        r"\+ \? \{ \} are literal characters here, unlike in grep"
    }
}

/// For a pattern without a match: says that it looks written for grep, and
/// which command finds what was probably meant. That is tried first, since the
/// pattern can be read in more than one way. Returns whether it finds anything.
fn push_grep_hint(message: &mut String, query: &Query, config: &Config) -> bool {
    if query.is_negated() || query.fixed || !grep_syntax::looks_like_grep(&query.pattern) {
        return false;
    }
    let readings = grep_readings(query);
    let Some((likely, _)) = readings.first() else {
        return false;
    };
    let explanation = grep_explanation(&query.pattern);
    let likely = on_one_line(&likely.pattern);
    let first_found = |readings: &[(Query, Regex)]| {
        readings.iter().find_map(|(query, regex)| {
            let (matches, _) = count(query, regex.clone(), config)?;
            Some((query.clone(), plural(matches, "matching line")))
        })
    };
    let without_globs = format!("without {}, this finds", query.globs.options());
    let mut action = "this finds";
    let mut found = first_found(&readings);
    if found.is_none() && !query.globs.is_empty() {
        action = &without_globs;
        let without = |(query, regex): (Query, Regex)| (query.without_globs(), regex);
        let readings: Vec<_> = readings.into_iter().map(without).collect();
        found = first_found(&readings);
    }
    if let Some((query, count)) = &found {
        let label = format!("{explanation}; {action} {count}");
        push_command(message, &label, query);
    } else {
        *message += &format!("\n{explanation}; '{likely}' has no match either");
    }
    found.is_some()
}

/// For a search without a match: whether `-g` or `-t` is the reason.
fn push_glob_hint(message: &mut String, query: &Query, config: &Config) {
    let options = query.globs.options();
    let query = query.without_globs();
    let found = build(&query).ok();
    match found.and_then(|regex| count(&query, regex, config)) {
        Some((matches, files)) => {
            let files = plural(files, "file");
            let found = if query.listing == Some(Listing::Lacking) {
                files
            } else {
                format!("{} in {files}", plural(matches, "matching line"))
            };
            let label = format!("without {options}, this finds {found}");
            push_command(message, &label, &query);
        }
        None => *message += &format!("\nthere is no match without {options} either"),
    }
}

/// Explains why there is nothing to show, and what might help.
fn nothing_to_show(query: &Query, config: &Config, tally: &Tally) -> Error {
    if tally.matches > 0 {
        let count = if query.listing == Some(Listing::Lacking) {
            plural(tally.files, "file") + " without a match"
        } else if query.listing.is_some() {
            plural(tally.files, "file") + " with a match"
        } else {
            plural(tally.matches, "matching line")
        };
        let message = format!("cannot skip {}: there are only {count}", query.skip);
        return Error::new(ErrorCode::Usage, message);
    }
    let what = match query.listing {
        Some(Listing::Lacking) => "no file without a match for",
        _ if query.invert => "no line without a match for",
        _ => "no match for",
    };
    let mut message = format!("{what} '{}'", on_one_line(&query.pattern));
    if let Some(piped) = &query.piped
        && query.reads_only_stdin()
    {
        message += if piped.is_empty {
            ": stdin is empty"
        } else {
            " in stdin"
        };
        message += piped.note();
    }
    let mut code = ErrorCode::NotFound;
    // Files are searched if they are given as such.
    let has_globs = !query.globs.is_empty() && query.directories().next().is_some();
    let is_left_empty = has_globs && tally.listed == 0;
    let options = query.globs.options();
    if is_left_empty {
        message += &format!("; no file in the directories searched passes {options}");
    } else if has_globs {
        // "-g lets through", but "-g and -t let through".
        let lets = if options.contains(' ') { "let" } else { "lets" };
        message += &match tally.listed {
            1 => format!(" in the only file that {options} {lets} through"),
            count => format!(" in the {count} files that {options} {lets} through"),
        };
    }
    if let Some(unreadable) = tally.unreadable_note() {
        // As with grep: the match may be in what could not be read.
        code = ErrorCode::Io;
        message = format!("{message}, but {unreadable}");
    }
    let is_explained = push_grep_hint(&mut message, query, config);
    let has_break = query.pattern.contains('\n');
    if has_break || (!query.fixed && query.pattern.replace(r"\\", "").contains(r"\n")) {
        message +=
            "\nthe pattern is matched against one line at a time, so a line break never matches";
    }
    if cfg!(windows) && std::env::var_os("MSYSTEM").is_some() {
        if looks_rewritten(&query.pattern) {
            message += "\nGit Bash turns a leading / of an argument into a Windows path; \
                        start the pattern with [/] instead";
        }
        if query.globs.texts().iter().any(|glob| looks_rewritten(glob)) {
            message += "\nGit Bash turns a leading / of an argument into a Windows path; \
                        start the glob with ./ instead";
        }
    }
    if !query.no_ignore && skips_files(query, tally.listed, true, false) {
        let label = "ignore rules left out some files; to search them too";
        let query = Query {
            no_ignore: true,
            ..query.clone()
        };
        push_command(&mut message, label, &query);
    } else if is_left_empty && !query.hidden {
        // A glob such as `.env` asks for hidden files, which may be ignored too.
        let finds_files = |no_ignore: &bool| skips_files(query, 0, *no_ignore, true);
        let no_ignore = [query.no_ignore, true].into_iter().find(finds_files);
        if let Some(no_ignore) = no_ignore {
            let label = "matches hidden files, which were left out; to search them too";
            let label = &format!("{options} {label}");
            let query = Query {
                no_ignore,
                hidden: true,
                ..query.clone()
            };
            push_command(&mut message, label, &query);
        }
    }
    if has_globs && !is_explained {
        push_glob_hint(&mut message, query, config);
    }
    match query.unread {
        Some(Unread::Empty) => {
            message += "\nthe current directory was searched, as stdin was empty";
        }
        Some(_) => {
            let label = "the current directory was searched and not stdin, which this does";
            push_command(&mut message, label, &query.for_stdin());
        }
        None => {}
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
        *message += &format!("\n{label}: {}{command}", query.pipe());
    }
}

fn walk(query: &Query, root: &Path) -> WalkBuilder {
    walk_with(query, root, query.no_ignore)
}

fn walk_with(query: &Query, root: &Path, enters_git: bool) -> WalkBuilder {
    let filter = Filter {
        no_ignore: query.no_ignore,
        hidden: query.hidden,
    };
    let mut builder = crate::files::walk(root, filter);
    builder
        .follow_links(query.follow)
        .max_depth(query.max_depth);
    let passes_globs = query.globs.filter(root);
    builder.filter_entry(move |entry| {
        let is_dir = entry.file_type().is_some_and(|kind| kind.is_dir());
        (enters_git || entry.file_name() != ".git") && passes_globs(entry.path(), is_dir)
    });
    builder
}

/// Whether a followed link leads back to a directory above it.
fn is_loop(error: &ignore::Error) -> bool {
    match error {
        ignore::Error::Loop { .. } => true,
        ignore::Error::WithPath { err, .. }
        | ignore::Error::WithDepth { err, .. }
        | ignore::Error::WithLineNumber { err, .. } => is_loop(err),
        _ => false,
    }
}

/// `None` for an entry that is no regular file.
fn as_file(entry: Result<ignore::DirEntry, ignore::Error>) -> Option<Result<PathBuf, String>> {
    match entry {
        // The files below were found on the way there.
        Err(error) if is_loop(&error) => None,
        Err(error) => Some(Err(error.to_string())),
        Ok(entry) => {
            let is_file = entry.file_type().is_some_and(|kind| kind.is_file());
            is_file.then(|| Ok(entry.into_path()))
        }
    }
}

/// Whether a search with these settings would find more than `listed` files.
/// Those of git itself do not count.
fn skips_files(query: &Query, listed: usize, no_ignore: bool, hidden: bool) -> bool {
    let all = Query {
        no_ignore,
        hidden: hidden || query.hidden,
        ..query.clone()
    };
    let files = query.directories().flat_map(|root| {
        let walk = walk_with(&all, root, false).build();
        walk.filter_map(as_file).filter(Result::is_ok)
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

fn search_tree(query: &Query, root: &Path, needle: &Needle, found: &mut impl Found) {
    let threads = thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let threads = threads.min(MAX_THREADS);
    let last = if found.is_full() { 0 } else { usize::MAX };
    let cutoff = &Cutoff(AtomicUsize::new(last));
    let mut walk = walk(query, root);
    walk.sort_by_file_name(|a, b| a.cmp(b));
    let (to_search, batches) = mpsc::sync_channel::<Batch>(4 * threads);
    let batches = &Mutex::new(batches);
    let (done, outcomes) = mpsc::channel();

    let listed = thread::scope(|scope| {
        let lister = scope.spawn(move || list_files(walk.build(), to_search));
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
        collect(outcomes.into_iter(), cutoff, needle, found);
        lister.join().unwrap_or_default()
    });
    found.tally().listed += listed;
}

/// Passes the files on in batches and returns their number.
fn list_files(walk: Walk, to_search: mpsc::SyncSender<Batch>) -> usize {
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
    results: &mut impl Found,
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
                    } => results.take(shown_path(&path), &encoding, lines, count),
                    Outcome::Unreadable(message) => results.tally().note_unreadable(message),
                }
            }
            if results.is_full() {
                cutoff.lower(0);
            }
        }
    }
}

impl Query {
    fn roots(&self) -> Vec<&Path> {
        if self.paths.is_empty() {
            return vec![Path::new(".")];
        }
        self.paths.iter().map(PathBuf::as_path).collect()
    }

    fn directories(&self) -> impl Iterator<Item = &Path> {
        let roots = self.roots().into_iter();
        roots.filter(|root| !is_stdin(root) && root.is_dir())
    }

    fn reads_stdin(&self) -> bool {
        self.paths.iter().any(|path| is_stdin(path))
    }

    fn reads_only_stdin(&self) -> bool {
        self.reads_stdin() && self.paths.len() == 1
    }

    /// Whether lines or files without a match are asked for.
    fn is_negated(&self) -> bool {
        self.invert || self.listing == Some(Listing::Lacking)
    }

    fn not_negated(&self) -> Self {
        Self {
            invert: false,
            listing: None,
            ..self.clone()
        }
    }

    /// Reads standard input if it is one of the paths. What the pattern may
    /// have meant is looked for as well, since there is no second time.
    fn with_stdin(&self, regex: &Regex, wanted: usize, is_brief: bool, config: &Config) -> Self {
        if !self.reads_stdin() {
            return self.clone();
        }
        let mut others = Vec::new();
        if !self.fixed && grep_syntax::looks_like_grep(&self.pattern) {
            let plain = self.not_negated();
            let itself = (plain.clone(), regex.clone());
            let itself = self.is_negated().then_some(itself);
            others.extend(itself.into_iter().chain(grep_readings(&plain)));
        }
        let others = others.into_iter().map(|(query, regex)| {
            let needle = needle(&query, regex, 0, config);
            (query.pattern, needle)
        });
        let others: Vec<_> = others.collect();
        // These need all of the input to tell whether the pattern was meant.
        let is_brief = is_brief && !(self.is_negated() && !others.is_empty());
        let needle = needle(self, regex.clone(), wanted, config);
        let piped = piped::scan(digest::stdin::Input::open(), &needle, &others, is_brief);
        Self {
            piped: Some(Arc::new(piped)),
            ..self.clone()
        }
    }

    /// The same search in standard input instead of the current directory.
    fn for_stdin(&self) -> Self {
        Self {
            paths: vec![STDIN.into()],
            globs: Globs::default(),
            skip: 0,
            no_ignore: false,
            hidden: false,
            follow: false,
            max_depth: None,
            ..self.clone()
        }
    }

    /// The error for standard input that may be meant or not. `paths` is empty.
    pub fn unclear_source(&self) -> Error {
        let mut message = "unclear what to search: standard input also belongs to the loop, \
                           function, script or other shell code around this command"
            .to_owned();
        let here = Self {
            paths: vec![".".into()],
            ..self.clone()
        };
        for (label, query) in [
            ("to search what is left of that input", self.for_stdin()),
            ("to search the current directory", here),
        ] {
            if let Some(command) = command_line(&query.args(&Overrides::default())) {
                message += &format!("\n{label}: {command}");
            }
        }
        Error::new(ErrorCode::Usage, message)
    }

    /// The same search after the output of the command was saved, which can then
    /// go on where this one ended.
    fn with_saved_stdin(&self) -> Self {
        let paths = self.paths.iter().map(|path| saved(path).to_owned());
        Self {
            paths: paths.collect(),
            ..self.clone()
        }
    }

    /// What stands before a command that reads standard input.
    fn pipe(&self) -> &'static str {
        if self.reads_stdin() { "COMMAND | " } else { "" }
    }

    /// What a header adds about standard input, read or not.
    fn stdin_note(&self) -> &'static str {
        match (&self.piped, self.unread) {
            (Some(piped), _) => piped.note(),
            (None, Some(Unread::Empty)) => " | stdin was empty",
            (None, Some(_)) => " | stdin not read",
            (None, None) => "",
        }
    }

    /// The same for JSON.
    fn stdin_state(&self) -> Option<&'static str> {
        self.unread.map(|unread| match unread {
            Unread::Empty => "empty",
            Unread::Silent | Unread::Waiting => "not_read",
        })
    }

    fn is_interrupted(&self) -> bool {
        self.piped.as_ref().is_some_and(|piped| piped.interrupted)
    }

    /// The command that searches standard input instead, if something is there.
    pub fn unread_hint(&self) -> Option<String> {
        let query = self.for_stdin();
        let is_waiting = self.unread == Some(Unread::Waiting);
        let command = is_waiting.then(|| command_line(&query.args(&Overrides::default())))?;
        Some(format!("to search stdin: {}{}", query.pipe(), command?))
    }

    /// The paths as they are named in JSON.
    fn path_names(&self) -> Vec<String> {
        let paths = self.roots().into_iter();
        paths
            .map(|path| path.to_string_lossy().into_owned())
            .collect()
    }

    /// The whole of what `-g` leaves only a part of.
    fn without_globs(&self) -> Self {
        Self {
            globs: Globs::default(),
            skip: 0,
            ..self.clone()
        }
    }

    /// The same search without what has no meaning for it.
    fn without_unused(&self) -> Self {
        let mut query = self.clone();
        if query.only_matching {
            query.whole = false;
            (query.before, query.after) = (0, 0);
        }
        query
    }

    /// What was probably meant if `root` is no file, but a glob in quotes.
    fn with_glob_for(&self, root: &Path) -> Option<Self> {
        let glob = root.to_str().filter(|text| text.contains('*'))?;
        let paths = self.paths.iter().filter(|path| *path != root);
        Some(Self {
            paths: paths.cloned().collect(),
            globs: self.globs.and(glob).ok()?,
            ..self.clone()
        })
    }

    /// A search with GNU grep for a pattern that only that one understands.
    fn grep_args(&self) -> Vec<OsString> {
        let options = if self.ignore_case { "-rnPi" } else { "-rnP" };
        let mut args: Vec<OsString> = vec!["grep".into(), options.into()];
        if self.pattern.starts_with('-') {
            args.push("-e".into());
        }
        args.push(self.pattern.clone().into());
        args.extend(self.roots().into_iter().map(path_operand));
        args
    }

    /// Whether the output says where lines are missing in between.
    fn has_gaps(&self) -> bool {
        self.whole || self.before > 0 || self.after > 0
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
        // Some only matter for lines.
        let prints_lines = self.listing.is_none();
        flag("-L", self.listing == Some(Listing::Lacking));
        flag("-l", self.listing == Some(Listing::Names));
        flag("-c", self.listing == Some(Listing::Counts));
        flag("-W", self.whole && prints_lines);
        flag("-o", self.only_matching && prints_lines);
        flag("-N", limits.no_line_numbers && prints_lines);
        flag("-v", self.invert);
        flag("-i", self.ignore_case);
        flag("-F", self.fixed);
        flag("-w", self.words);
        flag("-x", self.whole_line);
        flag("--no-ignore", self.no_ignore);
        flag("--hidden", self.hidden);
        flag("--follow", self.follow);
        let mut option = |name: &str, value: Option<usize>| {
            if let Some(value) = value {
                options.push(name.into());
                options.push(value.to_string().into());
            }
        };
        let some = |limit: Option<NonZeroUsize>| limit.map(NonZeroUsize::get);
        let default = Self::default_context(self.whole);
        let has_context = prints_lines && !self.only_matching;
        let context = |lines: usize| (has_context && lines != default).then_some(lines);
        if self.before == self.after {
            option("-C", context(self.before));
        } else {
            option("-B", context(self.before));
            option("-A", context(self.after));
        }
        option("--max-depth", self.max_depth);
        option("-m", some(limits.max_matches));
        option("--skip", (self.skip > 0).then_some(self.skip));
        option("--max-chars", some(limits.max_chars));
        option("--max-line-len", some(limits.max_line_len));

        options.extend(self.globs.type_args());
        for glob in self.globs.texts() {
            if glob.starts_with('-') {
                options.push(format!("--glob={glob}").into());
            } else {
                options.extend(["-g".into(), glob.into()]);
            }
        }

        let mut operands: Vec<OsString> = vec![self.pattern.clone().into()];
        operands.extend(self.paths.iter().map(|path| path_operand(path)));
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

/// Stands for the file that the user of a pipe saves the input to.
const SAVED: &str = "FILE";

fn saved(path: &Path) -> &Path {
    if is_stdin(path) {
        Path::new(SAVED)
    } else {
        path
    }
}

fn path_operand(path: &Path) -> OsString {
    if is_stdin(path) {
        STDIN.into()
    } else {
        operand(path)
    }
}

/// A command that needs a part of standard input that was not shown. That is
/// gone, so the input has to be saved first.
fn after_saving(command: &str) -> String {
    format!("a pipe is read only once; to go on: COMMAND > {SAVED}; {command}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_that_stand_for_a_class_or_a_name_are_not_uppercase() {
        for pattern in [
            "foo",
            r"\S+\Wfoo",
            r"\pLfoo",
            r"\p{Lu}",
            r"\x{AB}",
            "(?P<Name>foo)",
            "(?<Name>foo)",
        ] {
            assert!(!has_uppercase(pattern, false), "{pattern}");
        }
        for pattern in ["Foo", "[A-Z]", r"\\S", "(?P<name>F)", r"\bFoo"] {
            assert!(has_uppercase(pattern, false), "{pattern}");
        }
        assert!(has_uppercase(r"\S", true));
    }

    #[test]
    fn flags_of_one_pattern_do_not_reach_the_next() {
        let any = |patterns: [&str; 2], fixed| any_of(&patterns.map(str::to_owned), fixed);
        assert_eq!(any(["a", "b|c"], false), "a|b|c");
        assert_eq!(any(["(?i)a", "b"], false), "(?:(?i)a)|b");
        assert_eq!(any(["a.b", "("], true), r"a\.b|\(");
    }
}
