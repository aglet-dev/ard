//! Fits matches into the limits, and prints them.
//!
//! A match and its context are shown together or not at all, so the next
//! search can go on right after the last match shown.

use std::fmt::{self, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::enclosing::{self, Owner, Part, Source};
use super::piped::{LABEL, is_stdin};
use super::tally::{Found, Tally};
use super::{Query, after_saving, saved, scan};
use crate::budget::{Budget, elide_middle};
use crate::config::{Config, Overrides};
use crate::encoding::TextEncoding;
use crate::model::{Envelope, Error, ErrorCode};
use crate::reader::{GAP, line_prefix, line_range, plural, truncation_note};
use crate::resume::{Resume, command_line, json_args, shell_word};

/// For the name of a function that is not shown whole.
const MAX_LABEL: usize = 200;

/// The `data` object of `ard search --json`.
#[derive(Debug, Serialize)]
pub struct SearchData {
    pub pattern: String,
    /// The path as given, or `.`; bytes that are not Unicode are replaced.
    /// Several are separated by spaces.
    pub path: String,
    pub paths: Vec<String>,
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
    /// Why `path` is `.` and not `-` although something feeds standard input:
    /// `not_read` or `empty`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stdin: Option<&'static str>,
    /// A signal ended standard input early.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub interrupted: bool,
    pub files: Vec<FileMatches>,
}

#[derive(Debug, Serialize)]
pub struct FileMatches {
    pub path: String,
    pub encoding: String,
    pub encoding_guessed: bool,
    pub lines: Vec<Line>,
    /// What the lines belong to, if whole functions were asked for.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<Part>,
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
    /// This is one match and not the line, so nothing is missing before it.
    #[serde(skip)]
    is_piece: bool,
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
    unreadable_note: Option<String>,
}

/// The matches to print, taken in one by one.
pub(super) struct Page {
    query: Query,
    budget: Budget,
    config: Config,
    result: SearchResult,
    /// A match did not fit, so none after it is shown.
    is_full: bool,
    tally: Tally,
}

impl Page {
    pub fn new(query: &Query, config: &Config) -> Self {
        let paths = query.path_names();
        Self {
            query: query.clone(),
            budget: Budget::new(config),
            config: config.clone(),
            result: SearchResult {
                data: SearchData {
                    pattern: query.pattern.clone(),
                    path: paths.join(" "),
                    paths,
                    first_match: query.skip.saturating_add(1),
                    matches: 0,
                    more: false,
                    remaining_matches: 0,
                    total_matches: 0,
                    total_files: 0,
                    unreadable: 0,
                    stdin: query.stdin_state(),
                    interrupted: query.is_interrupted(),
                    files: Vec::new(),
                },
                labels: Vec::new(),
                query: query.clone(),
                lost_context: None,
                cut: Vec::new(),
                unreadable_note: None,
            },
            is_full: false,
            tally: Tally::default(),
        }
    }

    pub fn has_matches(&self) -> bool {
        self.result.data.matches > 0
    }

    pub fn finish(mut self) -> SearchResult {
        self.result.unreadable_note = self.tally.unreadable_note();
        let data = &mut self.result.data;
        data.unreadable = self.tally.unreadable;
        data.total_matches = self.tally.matches;
        data.total_files = self.tally.files;
        data.remaining_matches = data.total_matches - self.query.skip - data.matches;
        data.more = data.remaining_matches > 0;
        self.result
    }

    /// Ends the output. A file of which nothing was shown is not mentioned.
    fn stop_in(&mut self, file: usize) {
        self.is_full = true;
        if self.result.data.files[file].lines.is_empty() {
            self.result.data.files.pop();
            self.result.labels.pop();
        }
    }

    /// Like `take`, but shows the function or type around each match. All
    /// matches in it are shown at once, even if that is one too many.
    fn take_whole(
        &mut self,
        path: &Path,
        encoding: &TextEncoding,
        lines: Vec<scan::Line>,
        mut seen: usize,
    ) {
        let is_hit = |line: &&scan::Line| line.hit.is_some();
        let hits: Vec<usize> = lines.iter().filter(is_hit).map(|line| line.n).collect();
        let context = (self.query.before, self.query.after);
        let source = (!is_stdin(path)).then(|| Source::new(path, &hits, context));
        let source = source.flatten().unwrap_or_else(|| {
            let last = lines.last().map_or(0, |line| line.n);
            let windows = hits.iter().map(|n| Part::window(*n, context, last));
            Source {
                text: String::new(),
                parts: enclosing::merge(windows),
            }
        });
        let text: Vec<&str> = source.text.lines().collect();
        let mut file = None;
        for part in source.parts {
            let found = lines.iter().skip_while(|line| line.n < part.start);
            let found = found.take_while(|line| line.n <= part.end);
            let shown: Vec<scan::Line> = if text.is_empty() {
                found.cloned().collect()
            } else {
                let mut found = found.filter(is_hit).peekable();
                let all = (part.start..=part.end).zip(&text[part.start - 1..]);
                all.map(|(n, text)| match found.next_if(|line| line.n == n) {
                    Some(hit) => hit.clone(),
                    None => scan::Line::context(n, text),
                })
                .collect()
            };
            let hits = (0..shown.len()).filter(|index| shown[*index].hit.is_some());
            // An earlier search has shown those before.
            let hits: Vec<usize> = hits.skip(self.query.skip.saturating_sub(seen)).collect();
            seen += shown.iter().filter(is_hit).count();
            let Some(&first) = hits.first() else {
                continue;
            };
            let matches = self.result.data.matches;
            if matches > 0 && matches + hits.len() > self.config.max_matches.get() {
                self.is_full = true;
                return;
            }
            let index = *file.get_or_insert_with(|| self.add_file(path, encoding));
            if self.show(path, index, &shown, first, Some(&part)) {
                let file = &self.result.data.files[index];
                let start = file.parts.last().map_or(0, |part| part.start);
                let lines = file.lines.iter().filter(|line| line.n >= start);
                let shown = lines.filter(|line| line.match_col.is_some()).count();
                self.result.data.matches += shown.min(hits.len());
                self.is_full = shown < hits.len();
            } else {
                self.stop_in(index);
            }
            if self.is_full {
                return;
            }
        }
    }

    /// Adds each match in a line by itself. Returns `false` if they do not fit
    /// together. Of the first line, as many are shown as there is room for.
    fn show_pieces(&mut self, path: &Path, file: usize, line: &scan::Line) -> bool {
        let is_first = self.budget.used() == 0;
        let mut budget = self.budget.clone();
        let mut fitted: Vec<Line> = Vec::new();
        let mut cut = Vec::new();
        for piece in &line.pieces {
            let shown = &self.result.data.files[file].lines;
            let mut prefix = self.number(line.n, true).len();
            if shown.is_empty() && fitted.is_empty() {
                prefix += self.label_chars(file);
            }
            let total = piece.text.chars().count() + piece.dropped;
            let Some(shown) = budget.admit_chars(prefix, total) else {
                if !is_first {
                    return false;
                }
                cut.push(piece.start + 1);
                break;
            };
            if shown < total {
                cut.push(piece.start + shown + 1);
            }
            fitted.push(Line {
                n: line.n,
                match_col: Some(piece.start + 1),
                col: piece.start + 1,
                text: piece.text.chars().take(shown).collect(),
                truncated_chars: total - shown,
                is_piece: true,
            });
        }
        self.budget = budget;
        self.result.data.files[file].lines.extend(fitted);
        let cut = cut.into_iter().map(|col| {
            let resume = Resume::Column { line: line.n, col };
            (path.to_owned(), resume)
        });
        self.result.cut.extend(cut);
        true
    }

    fn number(&self, n: usize, is_match: bool) -> String {
        if self.config.no_line_numbers {
            String::new()
        } else {
            number(n, is_match)
        }
    }

    fn add_file(&mut self, path: &Path, encoding: &TextEncoding) -> usize {
        let path = with_slashes(path);
        // The first line of the output names standard input if it is alone.
        let label = if self.query.reads_only_stdin() {
            String::new()
        } else {
            label(&path)
        };
        self.result.labels.push(label);
        self.result.data.files.push(FileMatches {
            path: path.to_string_lossy().into_owned(),
            encoding: encoding.name(),
            encoding_guessed: encoding.is_guessed(),
            lines: Vec::new(),
            parts: Vec::new(),
        });
        self.result.data.files.len() - 1
    }

    /// What the line above the matches of a file takes.
    fn label_chars(&self, file: usize) -> usize {
        match self.result.labels[file].chars().count() {
            0 => 0,
            count => count + 1,
        }
    }

    /// Adds the match at index `hit` with the context around it. Returns
    /// `false` if that does not fit. The first match is always shown, with as
    /// much of its context on both sides as there is room for.
    fn show(
        &mut self,
        path: &Path,
        file: usize,
        lines: &[scan::Line],
        hit: usize,
        part: Option<&Part>,
    ) -> bool {
        let is_first = self.budget.used() == 0;
        let mut shown = 0..lines.len();
        let mut fitted = self.fit(file, lines, part, false);
        if fitted.is_none() && is_first {
            // Another match is not context.
            let is_hit = |line: &scan::Line| line.hit.is_some();
            let before = lines[..hit].iter().rposition(is_hit);
            let from = before.map_or(0, |index| index + 1);
            let after = lines[hit + 1..].iter().position(is_hit);
            let to = after.map_or(lines.len(), |index| hit + 1 + index);
            let around = |context: usize| {
                from.max(hit.saturating_sub(context))..to.min(hit.saturating_add(context + 1))
            };
            // The most context that fits is at least `low` and below `high`.
            let (mut low, mut high) = (0, lines.len());
            fitted = self.fit(file, &lines[around(0)], part, true);
            shown = around(0);
            while high - low > 1 {
                let middle = low + (high - low) / 2;
                let candidate = self.fit(file, &lines[around(middle)], part, false);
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
        if let Some(part) = part {
            self.result.data.files[file].parts.push(Part {
                start: lines[shown.start].n,
                end: lines[shown.end - 1].n,
                ..part.clone()
            });
        }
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
    fn fit(
        &self,
        file: usize,
        lines: &[scan::Line],
        part: Option<&Part>,
        forced: bool,
    ) -> Option<(Budget, Vec<Line>)> {
        let mut budget = self.budget.clone();
        let mut fitted = Vec::new();
        let shown = &self.result.data.files[file];
        let mut before = shown.lines.last().map(|line| line.n);
        let part = part.zip(lines.first()).map(|(part, line)| Part {
            start: line.n,
            end: lines[lines.len() - 1].n,
            ..part.clone()
        });
        for line in lines {
            let mut prefix = self.number(line.n, line.hit.is_some()).len();
            if before.is_none() {
                prefix += self.label_chars(file);
            }
            let part = part.as_ref().filter(|part| part.start == line.n);
            let heading = part.and_then(|part| heading(part, shown.parts.last()));
            if let Some(heading) = heading {
                prefix += heading.chars().count() + 1;
            } else if self.query.has_gaps() && is_apart(before, line.n) {
                prefix += GAP.len() + 1;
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
            is_piece: false,
        })
    }
}

impl Found for Page {
    fn tally(&mut self) -> &mut Tally {
        &mut self.tally
    }

    fn wanted(&self) -> usize {
        // Context of the last match that is shown ends where the next one begins.
        let shown = self
            .query
            .skip
            .saturating_add(self.config.max_matches.get());
        let more = if self.query.whole {
            // The last function shown may hold more matches.
            crate::blocks::LONG
        } else {
            0
        };
        shown.saturating_add(more).saturating_add(1)
    }

    fn is_full(&self) -> bool {
        self.is_full
    }

    fn take(
        &mut self,
        path: &Path,
        encoding: &TextEncoding,
        lines: Vec<scan::Line>,
        matches: usize,
    ) {
        let mut seen = self.tally.matches;
        self.tally.add(matches);
        if self.is_full {
            return;
        }
        if self.query.whole {
            self.take_whole(path, encoding, lines, seen);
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
            let first = lines[hit].n.saturating_sub(self.query.before);
            let last = lines[hit].n.saturating_add(self.query.after);
            while lines[from].n < first {
                from += 1;
            }
            let mut to = hit + 1;
            while to < hits.peek().copied().unwrap_or(lines.len()) && lines[to].n <= last {
                to += 1;
            }
            let index = *file.get_or_insert_with(|| self.add_file(path, encoding));
            let fits = if self.query.only_matching {
                self.show_pieces(path, index, &lines[hit])
            } else {
                self.show(path, index, &lines[from..to], hit - from, None)
            };
            if !fits {
                self.stop_in(index);
                return;
            }
            self.result.data.matches += 1;
            from = to;
        }
    }
}

/// The number of a line. `:` marks a match, as in the output of grep.
fn number(n: usize, is_match: bool) -> String {
    line_prefix(n, if is_match { ":" } else { "" })
}

fn is_apart(before: Option<usize>, n: usize) -> bool {
    before.is_some_and(|before| n > before + 1)
}

/// Names the function above lines that are only a part of it, unless the lines
/// before are from the same one.
fn heading(part: &Part, before: Option<&Part>) -> Option<String> {
    let symbol = part.longer_symbol()?;
    let is_known = before.is_some_and(|before| before.symbol.as_ref() == Some(symbol));
    let Owner {
        kind,
        name,
        start,
        end,
    } = symbol;
    let name = elide_middle(name, MAX_LABEL);
    let lines = line_range(*start, *end);
    (!is_known).then(|| format!("@@ {} {name}, lines {lines}", kind.name()))
}

/// Shows that `skipped` characters stand before the text.
fn mark_before(skipped: usize) -> String {
    match skipped {
        0 => String::new(),
        _ => format!("[truncated {skipped} chars] ..."),
    }
}

/// Without its number.
impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.is_piece {
            f.write_str(&mark_before(self.col - 1))?;
        }
        let rest = crate::budget::ClippedLine {
            text: &self.text,
            truncated_chars: self.truncated_chars,
        };
        write!(f, "{rest}")
    }
}

/// Every shell on Windows takes `/`, but Git Bash drops `\` outside of quotes.
pub(super) fn with_slashes(path: &Path) -> PathBuf {
    match path.to_str() {
        Some(text) if cfg!(windows) && !text.starts_with(r"\\") => text.replace('\\', "/").into(),
        _ => path.to_owned(),
    }
}

/// A path as it is, unless it would break the line or cannot be printed.
/// Then it is written the way a shell takes it.
pub(super) fn label(path: &Path) -> String {
    match path.to_str() {
        _ if is_stdin(path) => LABEL.to_owned(),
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
            ..self.query.with_saved_stdin()
        };
        next.args(limits)
    }

    /// What could not be searched, if there is something. The matches may then not
    /// be all there are.
    pub fn unreadable(&self) -> Option<Error> {
        let note = self.unreadable_note.clone()?;
        Some(Error::new(ErrorCode::Io, note))
    }

    /// Text output: header, matches by file, then commands for what is left.
    pub fn to_text(&self, limits: &Overrides) -> String {
        let mut out = self.header();
        out.push('\n');
        for (file, label) in self.data.files.iter().zip(&self.labels) {
            if !label.is_empty() {
                let _ = writeln!(out, "{label}");
            }
            let mut before = None;
            let mut parts = file.parts.iter().peekable();
            let mut last_part = None;
            for line in &file.lines {
                let part = parts.next_if(|part| part.start == line.n);
                let heading = part.and_then(|part| heading(part, last_part));
                last_part = part.or(last_part);
                if let Some(heading) = heading {
                    let _ = writeln!(out, "{heading}");
                } else if self.query.has_gaps() && is_apart(before, line.n) {
                    let _ = writeln!(out, "{GAP}");
                }
                if !limits.no_line_numbers {
                    out += &number(line.n, line.match_col.is_some());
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
        // What is left of standard input is gone.
        let (next, is_gone) = if self.data.more {
            (Some(self.next_search(limits)), self.query.reads_stdin())
        } else {
            let next = hidden.map(|(path, resume)| resume.args(path, limits));
            (next, hidden.is_some_and(|(path, _)| is_stdin(path)))
        };
        let error = self.unreadable();
        let envelope = Envelope::success("search", self.data).incomplete(error);
        match next {
            Some(_) if is_gone => envelope.truncated(None),
            Some(args) => envelope.truncated(json_args(&args)),
            None => envelope,
        }
    }

    /// Which matches these are, of how many. What was searched for is in the
    /// command, so it is not repeated.
    fn header(&self) -> String {
        let data = &self.data;
        // More may be in what could not be read.
        let at_least = if data.unreadable > 0 { "at least " } else { "" };
        let is_piped = self.query.reads_only_stdin();
        let files = if is_piped {
            "stdin".to_owned()
        } else {
            plural(data.total_files, "file")
        };
        let is_cut = data.more || self.lost_context.is_some() || !self.cut.is_empty();
        let state = truncation_note(is_cut).to_owned() + self.query.stdin_note();
        if data.matches == data.total_matches {
            let ending = if data.matches == 1 { "" } else { "es" };
            return format!("{at_least}{} match{ending} in {files}{state}", data.matches);
        }
        let last = data.first_match + data.matches - 1;
        let ending = if data.matches == 1 { "" } else { "es" };
        let files = match data.files.len() {
            shown if is_piped || shown == data.total_files => files,
            shown => format!("{shown} of {files}"),
        };
        format!(
            "match{ending} {} of {at_least}{} in {files}{state}",
            line_range(data.first_match, last),
            data.total_matches,
        )
    }

    fn push_hints(&self, out: &mut String, limits: &Overrides) {
        let mut is_saved = false;
        // One command is enough once the input has to be saved.
        let mut hint = |label: &str, args: &[std::ffi::OsString], needs_stdin: bool| {
            let Some(command) = command_line(args).filter(|_| !(needs_stdin && is_saved)) else {
                return;
            };
            if needs_stdin {
                is_saved = true;
                let _ = writeln!(out, "{}", after_saving(&command));
            } else {
                let _ = writeln!(out, "{label}: {command}");
            }
        };
        if self.data.more {
            hint("next", &self.next_search(limits), self.query.reads_stdin());
        }
        if let Some((path, resume)) = &self.lost_context {
            let args = resume.args(saved(path), limits);
            hint("all context of the first match", &args, is_stdin(path));
        }
        if let Some((path, resume)) = self.cut.first() {
            let label = match resume {
                Resume::Column { line, .. } => format!("rest of line {line}"),
                _ => "next".to_owned(),
            };
            let args = resume.args(saved(path), limits);
            hint(&label, &args, is_stdin(path));
        }
        if self.cut.len() > 1 {
            let others = plural(self.cut.len() - 1, "more line");
            let _ = writeln!(out, "also cut: {others}");
        }
        if let Some(hint) = self.query.unread_hint() {
            let _ = writeln!(out, "{hint}");
        }
    }
}
