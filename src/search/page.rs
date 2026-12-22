//! Fits matches into the limits, and prints them.
//!
//! A match and its context are shown together or not at all, so the next
//! search can go on right after the last match shown.

use std::fmt::{self, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::{Query, scan};
use crate::budget::{Budget, elide_middle};
use crate::config::{Config, Overrides};
use crate::encoding::TextEncoding;
use crate::model::Envelope;
use crate::reader::{on_one_line, plural};
use crate::resume::{Resume, command_line, json_args, shell_word};

/// Header and hints share 500 characters, not counting what is searched for and
/// where in commands.
const MAX_HEADER_PATTERN: usize = 80;
const MAX_HEADER_PATH: usize = 100;

/// The `data` object of `ard search --json`.
#[derive(Debug, Serialize)]
pub struct SearchData {
    pub pattern: String,
    /// The path as given, or `.`; bytes that are not Unicode are replaced.
    pub path: String,
    /// Number of the first match shown, above 1 after `--skip`.
    pub first_match: usize,
    /// Matching lines shown.
    pub matches: usize,
    /// Whether there are matches after these.
    pub more: bool,
    /// Matching lines after these.
    pub remaining_matches: usize,
    /// All matching lines, shown or not, in the files that could be read.
    pub total_matches: usize,
    /// All files with a match.
    pub total_files: usize,
    /// Files and directories that could not be read.
    pub unreadable: usize,
    pub files: Vec<FileMatches>,
}

#[derive(Debug, Serialize)]
pub struct FileMatches {
    pub path: String,
    pub encoding: String,
    pub encoding_guessed: bool,
    pub lines: Vec<Line>,
}

#[derive(Debug, Serialize)]
pub struct Line {
    pub n: usize,
    /// Column of the first match in the line; `None` for a line of context.
    pub match_col: Option<usize>,
    /// Column at which `text` starts. Above 1 if a match is far into a long
    /// line.
    pub col: usize,
    pub text: String,
    /// Characters left out after `text`.
    pub truncated_chars: usize,
}

#[derive(Debug)]
pub struct SearchResult {
    pub data: SearchData,
    /// How each path is written in text output.
    labels: Vec<String>,
    query: Query,
    /// Context of the first match that did not fit the budget.
    lost_context: Option<(PathBuf, Resume)>,
    /// Lines of which a part is not shown.
    cut: Vec<(PathBuf, Resume)>,
    first_unreadable: Option<String>,
}

/// The matches to print, taken in one by one.
pub(super) struct Page {
    query: Query,
    budget: Budget,
    config: Config,
    result: SearchResult,
    /// A match did not fit, so none after it is shown.
    is_full: bool,
    files_listed: usize,
}

impl Page {
    pub fn new(query: &Query, config: &Config) -> Self {
        let root = query.root();
        Self {
            query: query.clone(),
            budget: Budget::new(config),
            config: config.clone(),
            result: SearchResult {
                data: SearchData {
                    pattern: query.pattern.clone(),
                    path: root.to_string_lossy().into_owned(),
                    first_match: query.skip.saturating_add(1),
                    matches: 0,
                    more: false,
                    remaining_matches: 0,
                    total_matches: 0,
                    total_files: 0,
                    unreadable: 0,
                    files: Vec::new(),
                },
                labels: Vec::new(),
                query: query.clone(),
                lost_context: None,
                cut: Vec::new(),
                first_unreadable: None,
            },
            is_full: false,
            files_listed: 0,
        }
    }

    pub fn has_matches(&self) -> bool {
        self.result.data.matches > 0
    }

    /// Matches taken in, shown or not.
    pub fn total_matches(&self) -> usize {
        self.result.data.total_matches
    }

    pub fn is_full(&self) -> bool {
        self.is_full
    }

    pub fn files_listed(&self) -> usize {
        self.files_listed
    }

    pub fn set_files_listed(&mut self, count: usize) {
        self.files_listed = count;
    }

    /// `message` starts with the path.
    pub fn note_unreadable(&mut self, message: String) {
        self.result.data.unreadable += 1;
        let short = message.strip_prefix("./").map(str::to_owned);
        let message = short.unwrap_or(message);
        self.result.first_unreadable.get_or_insert(message);
    }

    pub fn unreadable_note(&self) -> Option<String> {
        self.result.unreadable_note()
    }

    pub fn finish(mut self) -> SearchResult {
        let data = &mut self.result.data;
        data.remaining_matches = data.total_matches - self.query.skip - data.matches;
        data.more = data.remaining_matches > 0;
        self.result
    }

    /// Takes in the next file with its number of matches. `lines` may end after
    /// the first match that is not shown any more.
    pub fn take(
        &mut self,
        path: &Path,
        encoding: &TextEncoding,
        lines: Vec<scan::Line>,
        matches: usize,
    ) {
        let mut seen = self.result.data.total_matches;
        self.result.data.total_matches += matches;
        self.result.data.total_files += usize::from(matches > 0);
        if self.is_full {
            return;
        }
        let mut file = None;
        // Lines before this index are done with.
        let mut from = 0;
        let hits = (0..lines.len()).filter(|index| lines[*index].hit.is_some());
        let mut hits = hits.peekable();
        while let Some(hit) = hits.next() {
            seen += 1;
            if seen <= self.query.skip {
                from = hit + 1;
                continue;
            }
            if self.result.data.matches == self.config.max_matches.get() {
                self.is_full = true;
                return;
            }
            // Context ends where another match begins.
            let first = lines[hit].n.saturating_sub(self.query.context);
            let last = lines[hit].n.saturating_add(self.query.context);
            while lines[from].n < first {
                from += 1;
            }
            let mut to = hit + 1;
            while to < hits.peek().copied().unwrap_or(lines.len()) && lines[to].n <= last {
                to += 1;
            }
            let index = *file.get_or_insert_with(|| self.add_file(path, encoding));
            if !self.show(path, index, &lines[from..to], hit - from) {
                self.is_full = true;
                if self.result.data.files[index].lines.is_empty() {
                    self.result.data.files.pop();
                    self.result.labels.pop();
                }
                return;
            }
            self.result.data.matches += 1;
            from = to;
        }
    }

    fn add_file(&mut self, path: &Path, encoding: &TextEncoding) -> usize {
        let path = with_slashes(path);
        self.result.labels.push(label(&path));
        self.result.data.files.push(FileMatches {
            path: path.to_string_lossy().into_owned(),
            encoding: encoding.name(),
            encoding_guessed: encoding.is_guessed(),
            lines: Vec::new(),
        });
        self.result.data.files.len() - 1
    }

    /// Adds the match at index `hit` with the context around it. Returns
    /// `false` if that does not fit. The first match is always shown, with as
    /// much of its context on both sides as there is room for.
    fn show(&mut self, path: &Path, file: usize, lines: &[scan::Line], hit: usize) -> bool {
        let is_first = self.budget.used() == 0;
        let mut shown = 0..lines.len();
        let mut fitted = self.fit(file, lines, false);
        if fitted.is_none() && is_first {
            let around = |context: usize| {
                hit.saturating_sub(context)..lines.len().min(hit.saturating_add(context + 1))
            };
            // The most context that fits is at least `low` and below `high`.
            let (mut low, mut high) = (0, lines.len());
            fitted = self.fit(file, &lines[around(0)], true);
            shown = around(0);
            while high - low > 1 {
                let middle = low + (high - low) / 2;
                let candidate = self.fit(file, &lines[around(middle)], false);
                if candidate.is_some() {
                    (low, fitted, shown) = (middle, candidate, around(middle));
                } else {
                    high = middle;
                }
            }
            if shown != (0..lines.len()) {
                let resume = Resume::Line {
                    start: lines[0].n,
                    end: lines.last().map(|line| line.n),
                };
                self.result.lost_context = Some((path.to_owned(), resume));
            }
        }
        let Some((budget, fitted)) = fitted else {
            return false;
        };
        self.budget = budget;
        for line in fitted {
            let shown = line.text.chars().count();
            let col = if line.truncated_chars > 0 {
                line.col + shown
            } else {
                1
            };
            if line.truncated_chars > 0 || line.col > 1 {
                let resume = Resume::Column { line: line.n, col };
                self.result.cut.push((path.to_owned(), resume));
            }
            self.result.data.files[file].lines.push(line);
        }
        true
    }

    /// The lines as they are printed and the budget left after them, or `None`
    /// if they do not fit. A match alone can be `forced` to fit.
    fn fit(&self, file: usize, lines: &[scan::Line], forced: bool) -> Option<(Budget, Vec<Line>)> {
        let mut budget = self.budget.clone();
        let mut fitted = Vec::new();
        let mut before = self.result.data.files[file].lines.last().map(|line| line.n);
        for line in lines {
            let mut prefix = number(line.n, line.hit.is_some()).len();
            match before {
                None => prefix += self.result.labels[file].chars().count() + 1,
                Some(before) if self.query.context > 0 && line.n > before + 1 => {
                    prefix += SEPARATOR.len() + 1;
                }
                Some(_) => {}
            }
            fitted.push(self.admit(&mut budget, prefix, line)?);
            if budget.is_exhausted() && !forced {
                return None;
            }
            before = Some(line.n);
        }
        Some((budget, fitted))
    }

    fn admit(&self, budget: &mut Budget, prefix: usize, line: &scan::Line) -> Option<Line> {
        let kept = line.text.chars().count();
        let total = line.skipped + kept + line.dropped;
        let max_chars = self.config.max_chars.get();
        let mut room = self.config.max_line_len.get();
        if budget.used() == 0 && prefix + total.min(room) + 1 > max_chars {
            // The budget clips this line, so the match has to come early.
            let markers = 2 * mark_before(total).len();
            room = room.min(max_chars.saturating_sub(prefix + markers).max(1));
        }
        let window = line.hit.map_or(0, |hit| hit.window(total, room));
        let start = window.max(line.skipped);
        let prefix = prefix + mark_before(start).len();
        let shown = budget.admit_chars(prefix, total - start)?;
        let text = line.text.chars().skip(start - line.skipped).take(shown);
        Some(Line {
            n: line.n,
            match_col: line.hit.map(|hit| hit.start + 1),
            col: start + 1,
            text: text.collect(),
            truncated_chars: total - start - shown,
        })
    }
}

/// Stands between lines of a file that do not follow each other, where context
/// was asked for.
const SEPARATOR: &str = "--";

/// The number of a line: `|` follows that of a match, `-` that of context.
fn number(n: usize, is_match: bool) -> String {
    let mark = if is_match { '|' } else { '-' };
    format!("{n:>4} {mark} ")
}

/// Shows that `skipped` characters stand before the text.
fn mark_before(skipped: usize) -> String {
    match skipped {
        0 => String::new(),
        _ => format!("[truncated {skipped} chars] ..."),
    }
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&number(self.n, self.match_col.is_some()))?;
        f.write_str(&mark_before(self.col - 1))?;
        let rest = crate::budget::ClippedLine {
            text: &self.text,
            truncated_chars: self.truncated_chars,
        };
        write!(f, "{rest}")
    }
}

/// Every shell on Windows takes `/`, but Git Bash drops `\` outside of quotes.
fn with_slashes(path: &Path) -> PathBuf {
    match path.to_str() {
        Some(text) if cfg!(windows) && !text.starts_with(r"\\") => text.replace('\\', "/").into(),
        _ => path.to_owned(),
    }
}

/// A path as it is, unless it would break the line or cannot be printed.
/// Then it is written the way a shell takes it.
fn label(path: &Path) -> String {
    match path.to_str() {
        Some(text) if !text.contains(char::is_control) => text.to_owned(),
        _ => shell_word(path.as_os_str()),
    }
}

impl SearchResult {
    /// The arguments of the search for the matches after these.
    fn next_search(&self, limits: &Overrides) -> Vec<std::ffi::OsString> {
        let skip = self.query.skip + self.data.matches;
        let next = Query {
            skip,
            ..self.query.clone()
        };
        next.args(limits)
    }

    fn unreadable_note(&self) -> Option<String> {
        let first = on_one_line(self.first_unreadable.as_ref()?);
        let first = elide_middle(&first, MAX_HEADER_PATH);
        Some(match self.data.unreadable {
            1 => format!("this could not be read: {first}"),
            count => format!("{count} files or directories could not be read, first: {first}"),
        })
    }

    /// Text output: header, matches by file, then commands for what is left.
    pub fn to_text(&self, limits: &Overrides) -> String {
        let mut out = self.header();
        out.push('\n');
        for (file, label) in self.data.files.iter().zip(&self.labels) {
            let _ = writeln!(out, "{label}");
            let mut before = None;
            for line in &file.lines {
                let is_apart = before.is_some_and(|before| line.n > before + 1);
                if is_apart && self.query.context > 0 {
                    let _ = writeln!(out, "{SEPARATOR}");
                }
                let _ = writeln!(out, "{line}");
                before = Some(line.n);
            }
        }
        self.push_hints(&mut out, limits);
        out
    }

    pub fn to_envelope(self, limits: &Overrides) -> Envelope<SearchData> {
        let hidden = self.lost_context.iter().chain(&self.cut).next();
        let next = if self.data.more {
            Some(self.next_search(limits))
        } else {
            hidden.map(|(path, resume)| resume.args(path, limits))
        };
        let envelope = Envelope::success("search", self.data);
        match next {
            Some(args) => envelope.truncated(json_args(&args)),
            None => envelope,
        }
    }

    fn header(&self) -> String {
        let data = &self.data;
        let short = |text: &str, max| elide_middle(&on_one_line(text), max).into_owned();
        let last = data.first_match + data.matches - 1;
        let range = if data.matches == 1 {
            format!("match {last}")
        } else {
            format!("matches {}-{last}", data.first_match)
        };
        // More may be in what could not be read.
        let at_least = if data.unreadable > 0 { "at least " } else { "" };
        let files = plural(data.total_files, "file");
        let files = match data.files.len() {
            shown if shown == data.total_files => files,
            shown => format!("{shown} of {files}"),
        };
        let more = match data.remaining_matches {
            0 => "no more results".to_owned(),
            count => format!("{at_least}{}", plural(count, "more result")),
        };
        let is_cut = data.more || self.lost_context.is_some() || !self.cut.is_empty();
        let state = if is_cut { "truncated" } else { "not truncated" };
        format!(
            "{} | {} | {range} of {at_least}{} in {files} | {more} | {state}",
            short(&data.pattern, MAX_HEADER_PATTERN),
            short(&data.path, MAX_HEADER_PATH),
            data.total_matches,
        )
    }

    fn push_hints(&self, out: &mut String, limits: &Overrides) {
        let mut hint = |label: &str, args: &[std::ffi::OsString]| {
            if let Some(command) = command_line(args) {
                let _ = writeln!(out, "{label}: {command}");
            }
        };
        if self.data.more {
            hint("next", &self.next_search(limits));
        }
        if let Some((path, resume)) = &self.lost_context {
            hint("all context of the first match", &resume.args(path, limits));
        }
        if let Some((path, resume)) = self.cut.first() {
            let label = match resume {
                Resume::Column { line, .. } => format!("rest of line {line}"),
                _ => "next".to_owned(),
            };
            hint(&label, &resume.args(path, limits));
        }
        if self.cut.len() > 1 {
            let others = plural(self.cut.len() - 1, "more line");
            let _ = writeln!(out, "also cut: {others}");
        }
        if let Some(note) = self.unreadable_note() {
            let _ = writeln!(out, "{note}");
        }
    }
}
