//! Reads ranges of lines, or the rest of one line, within the budget.
//!
//! The file is streamed. Only the text that will be shown is kept, so memory
//! does not grow with the file or with its longest line.

use std::collections::VecDeque;
use std::fmt::Write;
use std::fs::{self, File};
use std::io;
use std::ops::RangeInclusive;
use std::path::Path;

use serde::Serialize;

use crate::budget::{Budget, ClippedLine, elide_middle};
use crate::config::{Config, Overrides};
use crate::document::{self, Format};
use crate::encoding;
use crate::errors::Lines;
use crate::language::Language;
use crate::model::{Envelope, Error, ErrorCode};
use crate::resume::{self, Resume, command_line, json_args};
use crate::syntax;

/// Header and hints share 500 characters, not counting paths in commands.
pub(crate) const MAX_HEADER_PATH: usize = 120;
/// Of an open range, for the room that its last line number takes.
const MAX_LINE: usize = 9_999_999;

/// What to read. Lines and columns start at 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    /// `end` is included; `None` means the end of the file.
    Lines { start: usize, end: Option<usize> },
    /// The last `count` lines, or all of a shorter file.
    Last { count: usize },
    /// One line from a column on, not subject to the line limit.
    Column { line: usize, col: usize },
}

/// Lines `start` to `end`, both included. `None` means the end of the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: Option<usize>,
}

impl Span {
    fn check(self) -> Result<(), Error> {
        let Self { start, end } = self;
        match end {
            Some(end) if end < start => Err(Error::new(
                ErrorCode::Usage,
                format!("end line {end} is before start line {start}"),
            )),
            _ => Ok(()),
        }
    }
}

/// Puts ranges in the order of the file and joins those that touch, so that
/// each line is read once.
pub(crate) fn in_order(spans: &[Span]) -> Vec<Span> {
    let mut sorted = spans.to_vec();
    sorted.sort_by_key(|span| span.start);
    let mut joined: Vec<Span> = Vec::new();
    for span in sorted {
        let last = joined.last_mut();
        match last.filter(|last| {
            last.end
                .is_none_or(|end| span.start <= end.saturating_add(1))
        }) {
            Some(last) => last.end = last.end.zip(span.end).map(|(a, b)| a.max(b)),
            None => joined.push(span),
        }
    }
    joined
}

/// The `data` object of `ard read --json`.
#[derive(Debug, Serialize)]
pub struct ReadData {
    /// The path as given; bytes that are not Unicode are replaced.
    pub path: String,
    /// `notebook` or `pdf`, if the text was taken out of such a file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<&'static str>,
    pub encoding: String,
    pub encoding_guessed: bool,
    /// Malformed byte sequences in the whole file. Each is shown as U+FFFD.
    pub replacements: usize,
    pub start: usize,
    /// Last line shown; 0 for an empty file.
    pub end: usize,
    /// Column at which the text of the lines starts.
    pub col: usize,
    pub total_lines: usize,
    pub remaining_lines: usize,
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Line {
    pub n: usize,
    pub text: String,
    pub truncated_chars: usize,
    /// Says something about the lines after it, and is not part of the file.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub heading: bool,
}

/// What the lines of a document are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum View {
    Notebook {
        cells: usize,
        /// The numbers count the lines shown, not those of the file.
        is_renumbered: bool,
    },
    /// Each line is the text of a page, which holds line breaks.
    Pdf,
}

#[derive(Debug)]
pub struct Reading {
    pub data: ReadData,
    /// Every place where requested text was left out. Lines that were not
    /// reached come first, then the ends of long lines.
    pub hidden: Vec<Resume>,
    /// What was not reached, if several ranges were asked for.
    pub(crate) rest: Vec<Span>,
    /// Some of the ranges are past the end of the file.
    pub(crate) past_end: Option<Error>,
    /// `ard outline` can be used on the file.
    pub(crate) has_outline: bool,
    /// Set if this is not the file as it is.
    pub(crate) view: Option<View>,
    /// Part of the header.
    pub(crate) note: Option<String>,
    /// The file could be read as a document as well.
    pub(crate) is_raw: bool,
}

pub fn read(path: &Path, selection: Selection, config: &Config) -> Result<Reading, Error> {
    let budget = match selection {
        Selection::Column { .. } => Budget::without_line_limit(config),
        _ => Budget::new(config),
    };
    let all = [Span {
        start: 1,
        end: None,
    }];
    let (spans, last, col) = match selection {
        Selection::Lines { start, end } => ([Span { start, end }], None, 1),
        Selection::Last { count } => (all, Some(count), 1),
        Selection::Column { line, col } => {
            let end = Some(line);
            ([Span { start: line, end }], None, col)
        }
    };
    let (reading, _) = scan_file(path, &spans, last, col, budget, config)?;
    Ok(reading)
}

/// Reads ranges of one file. Returns what is left of the budget as well.
/// Fails only if none of the ranges can be read.
pub(crate) fn read_spans(
    path: &Path,
    spans: &[Span],
    budget: Budget,
    config: &Config,
) -> Result<(Reading, Budget), Error> {
    scan_file(path, &in_order(spans), None, 1, budget, config)
}

/// Reads a part of one line, to which the line limit does not apply.
pub(crate) fn read_columns(
    path: &Path,
    line: usize,
    columns: RangeInclusive<usize>,
    budget: Budget,
    config: &Config,
) -> Result<(Reading, Budget), Error> {
    let span = Span {
        start: line,
        end: Some(line),
    };
    let wanted = columns.end() + 1 - columns.start();
    let for_line = budget.for_line(wanted);
    let (mut reading, used) = scan_file(path, &[span], None, *columns.start(), for_line, config)?;
    // What comes after the part in its line was not asked for.
    if let [line] = &mut reading.data.lines[..]
        && line.text.chars().count() == wanted
    {
        line.truncated_chars = 0;
        reading.hidden.clear();
    }
    Ok((reading, budget.after(&used)))
}

/// `last` replaces the ranges by the last lines of the file. `spans` holds at
/// least one, in the order of the file.
fn scan_file(
    path: &Path,
    spans: &[Span],
    last: Option<usize>,
    col: usize,
    budget: Budget,
    config: &Config,
) -> Result<(Reading, Budget), Error> {
    spans.iter().try_for_each(|span| span.check())?;
    let failed = |error| cannot_read(path, &error);
    let mut file = open(path).map_err(|error| {
        let mut error = failed(error);
        if path.is_dir()
            && let Some(command) = command_line(&resume::outline_args(path))
        {
            error.message += &format!("; list it with '{command}'");
        }
        error
    })?;
    let format = Format::of(path, &mut file).map_err(failed)?;
    let is_raw = config.raw || (format == Some(Format::Notebook) && col > 1);
    let mut note = None;
    if let Some(format) = format.filter(|_| !is_raw && last.is_none()) {
        let request = document::Request {
            path,
            spans,
            budget: budget.clone(),
            config,
            col,
        };
        match document::read(format, &mut file, request)? {
            document::Outcome::Read(reading) => return Ok(*reading),
            document::Outcome::Plain(reason) => note = Some(reason),
        }
    }
    let Some(mut encoding) = encoding::sniff(&mut file).map_err(failed)? else {
        let mut error = binary(path);
        if format == Some(Format::Pdf)
            && let Some(command) = command_line(&resume::read_args(path))
        {
            error.message += &format!("; this prints its text: {command}");
        }
        return Err(error);
    };
    let mut scan = |spans: &[Span]| {
        let new = || Scanner::new(spans, col, budget.clone(), config.no_line_numbers);
        let mut scanner = new();
        let mut decoded = encoding::decode(&mut file, encoding, |text| scanner.push(text));
        if let Ok(None) = decoded {
            encoding = encoding::identify(&mut file)?;
            scanner = new();
            decoded = encoding::decode(&mut file, encoding, |text| scanner.push(text));
        }
        let replacements = decoded?.unwrap_or_default();
        let total_lines = scanner.finish();
        Ok((scanner, replacements, total_lines))
    };
    let last_lines;
    let spans = match last {
        Some(count) => {
            let (_, _, total_lines) = scan(&[]).map_err(failed)?;
            last_lines = [Span {
                start: total_lines.saturating_sub(count) + 1,
                end: None,
            }];
            &last_lines
        }
        None => spans,
    };
    let (scanner, replacements, total_lines) = scan(spans).map_err(failed)?;

    let past_end = past_end(path, spans, total_lines, "line")?;
    let exists = |span: &&Span| span.start <= total_lines.max(1);
    let start = spans.first().map_or(1, |span| span.start);
    if let Some(length) = scanner.too_short {
        let columns = plural(length, "column");
        let message = format!("column {col} is past the end of line {start}, which has {columns}");
        return Err(Error::new(ErrorCode::Usage, message));
    }

    let rest: Vec<Span> = scanner.refused.map_or_else(Vec::new, |line| {
        let is_ahead = |span: &Span| span.end.is_none_or(|end| end >= line);
        let ahead = spans.iter().filter(exists).copied().filter(is_ahead);
        let from_line = |span: Span| Span {
            start: span.start.max(line),
            ..span
        };
        ahead.map(from_line).collect()
    });
    let not_reached = rest.first().map(|span| Resume::Line {
        start: span.start,
        end: span.end,
    });
    let cut = scanner.lines.iter().filter(|line| line.truncated_chars > 0);
    let cut = cut.map(|line| Resume::Column {
        line: line.n,
        col: col + line.text.chars().count(),
    });
    let hidden = not_reached.into_iter().chain(cut).collect();
    let has_outline = Language::supported(path).is_ok()
        && file
            .metadata()
            .is_ok_and(|file| file.len() <= syntax::MAX_BYTES);
    let end = scanner.lines.last().map_or(0, |line| line.n);
    let reading = Reading {
        data: ReadData {
            path: path.to_string_lossy().into_owned(),
            format: None,
            encoding: encoding.name(),
            encoding_guessed: encoding.is_guessed(),
            replacements,
            start,
            end,
            col,
            total_lines,
            remaining_lines: total_lines - end,
            lines: scanner.lines,
        },
        hidden,
        rest,
        past_end,
        has_outline,
        view: None,
        is_raw: format.is_some() && note.is_none(),
        note,
    };
    Ok((reading, scanner.budget))
}

/// The error for the first of the ranges that starts past the end, which are in
/// order. Fails if all of them do.
pub(crate) fn past_end(
    path: &Path,
    spans: &[Span],
    total: usize,
    unit: &str,
) -> Result<Option<Error>, Error> {
    // Line 1 of an empty file is where reading it starts, not past its end.
    let is_past = |span: &&Span| span.start > total.max(1);
    let Some(past) = spans.iter().find(is_past) else {
        return Ok(None);
    };
    let message = format!(
        "start {unit} {} is past the end of '{}', which has {}",
        past.start,
        path.display(),
        plural(total, unit)
    );
    let error = Error::new(ErrorCode::Usage, message);
    match spans.first().filter(is_past) {
        Some(_) => Err(error),
        None => Ok(Some(error)),
    }
}

/// Opens a regular file. Anything else could block, or never end, and could
/// not be read again by the next command.
pub(crate) fn open(path: &Path) -> io::Result<File> {
    let kind = fs::metadata(path)?;
    if kind.is_dir() {
        return Err(io::Error::other("it is a directory"));
    }
    if !kind.is_file() {
        return Err(io::Error::other("it is not a regular file"));
    }
    File::open(path)
}

pub(crate) fn cannot_read(path: &Path, error: &io::Error) -> Error {
    Error::new(
        ErrorCode::Io,
        format!("cannot read '{}': {error}", path.display()),
    )
}

pub(crate) fn binary(path: &Path) -> Error {
    Error::new(
        ErrorCode::Binary,
        format!("'{}' is a binary file", path.display()),
    )
}

/// A path as headers show it: on one line and not too long.
pub(crate) fn header_path(path: &str) -> String {
    let escaped = on_one_line(path);
    elide_middle(&escaped, MAX_HEADER_PATH).into_owned()
}

pub(crate) fn encoding_note(encoding: &str, is_guessed: bool, replacements: usize) -> String {
    let guessed = if is_guessed { " (guessed)" } else { "" };
    let replaced = match replacements {
        0 => String::new(),
        count => format!(
            ", {} in the file replaced by U+FFFD",
            plural(count, "invalid sequence")
        ),
    };
    format!("{encoding}{guessed}{replaced}")
}

/// The same as part of a header, which says nothing about plain UTF-8.
pub(crate) fn encoding_cell(encoding: &str, is_guessed: bool, replacements: usize) -> String {
    match encoding_note(encoding, is_guessed, replacements) {
        note if note == "utf-8" => String::new(),
        note => format!(" | {note}"),
    }
}

/// Ends a header. Output that is complete says nothing about it.
pub(crate) fn truncation_note(is_truncated: bool) -> &'static str {
    if is_truncated { " | truncated" } else { "" }
}

/// `7` or `7-12`.
pub(crate) fn line_range(start: usize, end: usize) -> String {
    if start == end {
        start.to_string()
    } else {
        format!("{start}-{end}")
    }
}

pub(crate) fn plural(count: usize, noun: &str) -> String {
    let ending = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{ending}")
}

/// Escapes control characters: a line break in a file name must not break the
/// header.
pub(crate) fn on_one_line(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            let escaped = c.is_control().then(|| c.escape_default());
            let plain = escaped.is_none().then_some(c);
            escaped.into_iter().flatten().chain(plain)
        })
        .collect()
}

/// Stands before each line of code: its number, a mark if the line is special,
/// and a tab. A tab costs fewer tokens than any visible separator, as it goes
/// together with the indentation, and is what `cat -n` prints.
pub(crate) fn line_prefix(n: usize, mark: &str) -> String {
    format!("{n}{mark}\t")
}

/// Stands between lines that do not follow each other.
pub(crate) const GAP: &str = "--";

/// The same where lines have no numbers: tells which ones follow.
fn gap_before(lines: &[Line]) -> String {
    let next = first_range(lines);
    format!("{GAP} lines {}", line_range(next.start, next.end))
}

/// Lines up to the first gap. `lines` is not empty.
fn first_range(lines: &[Line]) -> Lines {
    let follows = lines
        .windows(2)
        .take_while(|pair| pair[1].n == pair[0].n + 1);
    let start = lines[0].n;
    Lines {
        start,
        end: start + follows.count(),
    }
}

/// Keeps commands apart from code that has no line numbers.
pub(crate) fn push_end_of_code(out: &mut String, limits: &Overrides) {
    if limits.no_line_numbers {
        let _ = writeln!(out, "{GAP}");
    }
}

impl Reading {
    /// Text output: header, numbered lines, then a command for hidden text.
    pub fn to_text(&self, path: &Path, limits: &Overrides) -> String {
        let mut out = self.header(limits);
        out.push('\n');
        self.push_body(&mut out, path, limits);
        if let Some(command) = self.outline_hint(path) {
            let _ = writeln!(out, "outline: {command}");
        }
        out
    }

    /// The numbered lines, and the commands for hidden text.
    pub(crate) fn push_body(&self, out: &mut String, path: &Path, limits: &Overrides) {
        if let Some(view) = self.view {
            self.push_document(out, view, limits);
            return self.push_hints(out, path, limits);
        }
        self.push_lines(out, limits);
        if !self.hidden.is_empty() {
            push_end_of_code(out, limits);
        }
        self.push_hints(out, path, limits);
    }

    fn push_lines(&self, out: &mut String, limits: &Overrides) {
        let mut before = None;
        for (index, line) in self.data.lines.iter().enumerate() {
            let is_apart = before.is_some_and(|before| line.n > before + 1);
            before = Some(line.n);
            if is_apart && limits.no_line_numbers {
                let _ = writeln!(out, "{}", gap_before(&self.data.lines[index..]));
            } else if is_apart {
                let _ = writeln!(out, "{GAP}");
            }
            if !limits.no_line_numbers {
                *out += &line_prefix(line.n, "");
            }
            let shown = ClippedLine {
                text: &line.text,
                truncated_chars: line.truncated_chars,
            };
            let _ = writeln!(out, "{shown}");
        }
    }

    /// Headings have no numbers, as nothing in the file looks like them.
    fn push_document(&self, out: &mut String, view: View, limits: &Overrides) {
        let mut lines = self.data.lines.iter().peekable();
        while let Some(line) = lines.next() {
            let shown = ClippedLine {
                text: &line.text,
                truncated_chars: line.truncated_chars,
            };
            if line.heading && view == View::Pdf {
                // Pages that say the same, such as those of a scan, are one line.
                let mut last = line.n;
                while let Some(next) = lines.next_if(|next| next.heading && next.text == line.text)
                {
                    last = next.n;
                }
                let pages = if last > line.n { "pages" } else { "page" };
                let range = line_range(line.n, last);
                let _ = writeln!(out, "{GAP} {pages} {range}: {shown}");
            } else if view == View::Pdf {
                let _ = writeln!(out, "{GAP} page {}\n{shown}", line.n);
            } else if line.heading {
                let _ = writeln!(out, "{GAP} {shown}");
            } else if limits.no_line_numbers {
                let _ = writeln!(out, "{shown}");
            } else {
                let _ = writeln!(out, "{}{shown}", line_prefix(line.n, ""));
            }
        }
    }

    /// One of several files: header, numbered lines, and commands for the ends
    /// of long lines. What was not reached is left to the caller.
    pub(crate) fn push_section(&self, out: &mut String, path: &Path, limits: &Overrides) {
        *out += &self.header(limits);
        out.push('\n');
        self.push_lines_and_cuts(out, path, limits);
    }

    /// The numbered lines, and commands for the ends of long ones. Returns
    /// whether there are such commands.
    pub(crate) fn push_lines_and_cuts(
        &self,
        out: &mut String,
        path: &Path,
        limits: &Overrides,
    ) -> bool {
        match self.view {
            Some(view) => self.push_document(out, view, limits),
            None => self.push_lines(out, limits),
        }
        let cut = self.hidden.iter();
        let cut = cut.filter(|hidden| !matches!(hidden, Resume::Line { .. }));
        let cut: Vec<&Resume> = cut.collect();
        let limits = &self.limits(limits);
        if !cut.is_empty() && self.view.is_none() {
            push_end_of_code(out, limits);
        }
        push_cut_lines(out, &cut, path, limits);
        !cut.is_empty()
    }

    /// The command for the outline, if lines were left out.
    pub(crate) fn outline_hint(&self, path: &Path) -> Option<String> {
        let stopped = matches!(self.hidden.first(), Some(Resume::Line { .. }));
        let command = command_line(&resume::outline_args(path));
        command.filter(|_| stopped && self.has_outline)
    }

    pub fn to_envelope(self, path: &Path, limits: &Overrides) -> Envelope<ReadData> {
        let next = self.hidden.first();
        let next = next.map(|next| next.args(path, &self.limits(limits)));
        let envelope = Envelope::success("read", self.data);
        match next {
            Some(args) => envelope.truncated(json_args(&args)),
            None => envelope,
        }
    }

    /// The next command must not read the file as a document if this one did not.
    fn limits(&self, limits: &Overrides) -> Overrides {
        Overrides {
            raw: self.is_raw,
            ..limits.clone()
        }
    }

    /// Where the lines are, in the form that `ard read` takes. The rest is said
    /// only if it is out of the ordinary.
    fn header(&self, limits: &Overrides) -> String {
        let data = &self.data;
        if let Some(view) = self.view {
            return self.document_header(view);
        }
        let total = data.total_lines;
        let gaps = data.lines.windows(2);
        let gaps = gaps.filter(|pair| pair[1].n > pair[0].n + 1).count();
        let range = match &data.lines[..] {
            [] => " | empty file".to_owned(),
            [line] if data.col > 1 => {
                let last = data.col - 1 + line.text.chars().count();
                format!(
                    ":{} of {total}, columns {}-{last} of {}",
                    line.n,
                    data.col,
                    last + line.truncated_chars
                )
            }
            _ if gaps > 0 && limits.no_line_numbers => {
                let first = first_range(&data.lines);
                format!(":{} of {total}", line_range(first.start, first.end))
            }
            _ if gaps > 0 => format!(" | {} ranges of {}", gaps + 1, plural(total, "line")),
            _ => format!(":{} of {total}", line_range(data.start, data.end)),
        };
        let note = self.note.as_ref();
        format!(
            "{}{range}{}{}{}",
            header_path(&data.path),
            encoding_cell(&data.encoding, data.encoding_guessed, data.replacements),
            note.map_or_else(String::new, |note| format!(" | {note}")),
            truncation_note(!self.hidden.is_empty()),
        )
    }

    /// Also says what the numbers mean, as an agent may edit by them.
    fn document_header(&self, view: View) -> String {
        let data = &self.data;
        let range = line_range(data.start, data.end.max(data.start));
        let what = match view {
            View::Pdf => format!("{} | text of a PDF", plural(data.total_lines, "page")),
            View::Notebook {
                cells,
                is_renumbered,
            } => {
                let numbers = if is_renumbered {
                    "numbers count the lines shown, not those of the file"
                } else {
                    "numbers are lines of the file"
                };
                let cells = plural(cells, "cell");
                let total = data.total_lines;
                format!("{total} | notebook, {cells}; {numbers}; --raw shows its JSON")
            }
        };
        let note = self.note.as_ref();
        format!(
            "{}:{range} of {what}{}{}{}",
            header_path(&data.path),
            encoding_cell(&data.encoding, data.encoding_guessed, data.replacements),
            note.map_or_else(String::new, |note| format!(" | {note}")),
            truncation_note(!self.hidden.is_empty()),
        )
    }

    /// Prints the next command and, when lines were cut, how to read the rest
    /// of the first one.
    fn push_hints(&self, out: &mut String, path: &Path, limits: &Overrides) {
        // The shims show the file as it is, without being asked to.
        if self.is_raw && !limits.raw && !self.hidden.is_empty() {
            let command = command_line(&resume::read_args(path));
            if let Some(command) = command {
                let _ = writeln!(out, "cells and text output only: {command}");
            }
        }
        let limits = &self.limits(limits);
        let Some((first, others)) = self.hidden.split_first() else {
            return;
        };
        if let Some(command) = command_line(&first.args(path, limits)) {
            let _ = writeln!(out, "next: {command}");
        }
        let others: Vec<&Resume> = others.iter().collect();
        match first {
            Resume::Column { .. } if self.view.is_none() => push_cut_count(out, others.len()),
            Resume::Column { .. } => {
                if let Some(next @ Resume::Line { .. }) = others.first()
                    && let Some(command) = command_line(&next.args(path, limits))
                {
                    let _ = writeln!(out, "after that: {command}");
                }
            }
            _ => push_cut_lines(out, &others, path, limits),
        }
    }
}

/// Prints how to read the rest of the first of the lines that were cut. The
/// others are marked in place and only counted here.
pub(crate) fn push_cut_lines(out: &mut String, cut: &[&Resume], path: &Path, limits: &Overrides) {
    let Some((first, others)) = cut.split_first() else {
        return;
    };
    let label = match first {
        Resume::Column { line, .. } => format!("rest of line {line}"),
        Resume::Whole { line, .. } => format!("whole line {line}"),
        _ => return,
    };
    if let Some(command) = command_line(&first.args(path, limits)) {
        let _ = writeln!(out, "{label}: {command}");
    }
    push_cut_count(out, others.len());
}

fn push_cut_count(out: &mut String, others: usize) {
    if others > 0 {
        let others = plural(others, "more line");
        let _ = writeln!(out, "cut at the same column: {others}");
    }
}

/// Receives the decoded text in pieces of any size, counts the lines and keeps
/// the selected ones.
struct Scanner {
    budget: Budget,
    /// The range that is being read, or that comes next.
    start: usize,
    end: usize,
    /// The ranges after it.
    later: VecDeque<Span>,
    col: usize,
    no_line_numbers: bool,

    /// Number of the line being received.
    line: usize,
    /// Whether that line holds any text yet. A final line break ends the last
    /// line; it does not start another.
    line_open: bool,
    /// A `\r` is held back until it is known whether `\n` follows.
    held_cr: bool,
    /// Characters left to skip before `col`.
    skip: usize,
    head: String,
    head_room: usize,
    dropped: usize,

    lines: Vec<Line>,
    /// First selected line that did not fit the budget.
    refused: Option<usize>,
    /// Length of the selected line, if it ends before `col`.
    too_short: Option<usize>,
}

impl Scanner {
    /// The ranges are in order and do not touch.
    fn new(spans: &[Span], col: usize, budget: Budget, no_line_numbers: bool) -> Self {
        let mut scanner = Self {
            head_room: budget.head_chars(),
            budget,
            start: 0,
            end: 0,
            later: spans.iter().copied().collect(),
            col,
            no_line_numbers,
            line: 1,
            line_open: false,
            held_cr: false,
            skip: col - 1,
            head: String::new(),
            dropped: 0,
            lines: Vec::new(),
            refused: None,
            too_short: None,
        };
        scanner.next_span();
        scanner
    }

    fn next_span(&mut self) {
        let none = Span {
            start: usize::MAX,
            end: None,
        };
        let Span { start, end } = self.later.pop_front().unwrap_or(none);
        self.start = start;
        self.end = end.unwrap_or(usize::MAX);
    }

    fn is_selected(&self) -> bool {
        self.refused.is_none() && (self.start..=self.end).contains(&self.line)
    }

    fn push(&mut self, mut text: &str) {
        if text.is_empty() {
            return;
        }
        self.line_open = !text.ends_with('\n');
        while !text.is_empty() && self.refused.is_none() {
            if self.line < self.start {
                let breaks = count_breaks(text);
                if self.line + breaks < self.start {
                    self.line += breaks;
                    return;
                }
                let last_skipped = text.match_indices('\n').nth(self.start - self.line - 1);
                let (index, _) = last_skipped.expect("the breaks were just counted");
                text = &text[index + 1..];
                self.line = self.start;
                continue;
            }
            let Some(index) = text.find('\n') else {
                self.extend_line(text);
                return;
            };
            self.extend_line(&text[..index]);
            self.end_line();
            text = &text[index + 1..];
        }
        self.line += count_breaks(text);
    }

    /// Takes in the end of the file and returns the number of lines.
    fn finish(&mut self) -> usize {
        if self.line_open {
            if self.is_selected() {
                if self.held_cr {
                    self.keep("\r");
                }
                self.end_line();
            } else {
                self.line += 1;
            }
        }
        self.line - 1
    }

    fn extend_line(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.held_cr {
            self.keep("\r");
        }
        let without_cr = text.strip_suffix('\r');
        self.held_cr = without_cr.is_some();
        self.keep(without_cr.unwrap_or(text));
    }

    /// Adds text to the current line: skipped, kept or only counted.
    fn keep(&mut self, text: &str) {
        let (skipped, text) = split_at_char(text, self.skip);
        self.skip -= skipped.chars().count();
        let (kept, dropped) = split_at_char(text, self.head_room);
        self.head_room -= kept.chars().count();
        self.head += kept;
        self.dropped += dropped.chars().count();
    }

    fn end_line(&mut self) {
        if self.col > 1 && self.head.is_empty() {
            self.too_short = Some(self.col - 1 - self.skip);
        }
        let is_after_gap = self.lines.last().is_some_and(|last| self.line > last.n + 1);
        let prefix = if self.no_line_numbers {
            // The last line of the range is not known yet, so this may be a
            // little too much.
            let range = Lines {
                start: self.line,
                end: self.end.min(MAX_LINE),
            };
            let gap = format!("{GAP} lines {}\n", line_range(range.start, range.end));
            if is_after_gap { gap.len() } else { 0 }
        } else {
            let gap = if is_after_gap { GAP.len() + 1 } else { 0 };
            gap + line_prefix(self.line, "").len()
        };
        match self.budget.admit_head(prefix, &self.head, self.dropped) {
            Some(shown) => self.lines.push(Line {
                n: self.line,
                text: shown.text.to_owned(),
                truncated_chars: shown.truncated_chars,
                heading: false,
            }),
            None => self.refused = Some(self.line),
        }
        self.line += 1;
        if self.line > self.end {
            self.next_span();
        }
        self.held_cr = false;
        self.head.clear();
        self.head_room = self.budget.head_chars();
        self.dropped = 0;
    }
}

fn count_breaks(text: &str) -> usize {
    text.bytes().filter(|byte| *byte == b'\n').count()
}

/// Splits after `chars` characters, or at the end of a shorter text.
fn split_at_char(text: &str, chars: usize) -> (&str, &str) {
    // Bytes bound characters, which spares short lines the search.
    if text.len() <= chars {
        return (text, "");
    }
    let index = text.char_indices().nth(chars);
    text.split_at(index.map_or(text.len(), |(index, _)| index))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::OnInvalid;

    fn config(max_chars: usize, max_line_len: usize) -> Config {
        let overrides = Overrides {
            max_chars: max_chars.try_into().ok(),
            max_line_len: max_line_len.try_into().ok(),
            max_matches: None,
            no_line_numbers: false,
            raw: false,
        };
        Config::resolve(&overrides, OnInvalid::Reject, |_| None).unwrap()
    }

    fn scanner(selection: Selection, config: &Config) -> Scanner {
        let (span, col, budget) = match selection {
            Selection::Lines { start, end } => (Span { start, end }, 1, Budget::new(config)),
            Selection::Column { line, col } => {
                let end = Some(line);
                let budget = Budget::without_line_limit(config);
                (Span { start: line, end }, col, budget)
            }
            Selection::Last { .. } => unreachable!(),
        };
        Scanner::new(&[span], col, budget, false)
    }

    fn scan(pieces: &[&str], selection: Selection, config: &Config) -> (Vec<String>, usize) {
        let mut scanner = scanner(selection, config);
        for piece in pieces {
            scanner.push(piece);
        }
        let total = scanner.finish();
        (scanner.lines.into_iter().map(|l| l.text).collect(), total)
    }

    const ALL: Selection = Selection::Lines {
        start: 1,
        end: None,
    };

    #[test]
    fn line_breaks_end_lines_and_nothing_else_does() {
        let cases: [(&str, &[&str]); 9] = [
            ("", &[]),
            ("\n", &[""]),
            ("a", &["a"]),
            ("a\n", &["a"]),
            ("a\n\n", &["a", ""]),
            ("a\r\nb\r\n", &["a", "b"]),
            // Only the \r that belongs to a line break is dropped.
            ("a\r\r\nb\rc\r", &["a\r", "b\rc\r"]),
            ("\r", &["\r"]),
            ("a\u{2028}b\u{b}c", &["a\u{2028}b\u{b}c"]),
        ];
        for (text, expected) in cases {
            let (lines, total) = scan(&[text], ALL, &config(1000, 300));
            assert_eq!(lines, expected, "{text:?}");
            assert_eq!(total, expected.len(), "{text:?}");
        }
    }

    #[test]
    fn piece_boundaries_do_not_change_the_result() {
        let text = "漢字\r\n\r\n🦀 long line, cut\rhere\r\r\nlast é\r";
        let selections = [
            ALL,
            Selection::Lines {
                start: 2,
                end: Some(3),
            },
            Selection::Lines {
                start: 4,
                end: None,
            },
            Selection::Column { line: 3, col: 5 },
        ];
        for selection in selections {
            for limits in [config(1000, 300), config(1000, 4), config(30, 4)] {
                let whole = scan(&[text], selection, &limits);
                assert_eq!(whole.1, 4);
                let single: Vec<String> = text.chars().map(String::from).collect();
                let single: Vec<&str> = single.iter().map(String::as_str).collect();
                assert_eq!(scan(&single, selection, &limits), whole);
                for (index, _) in text.char_indices() {
                    let (a, b) = text.split_at(index);
                    assert_eq!(scan(&[a, b], selection, &limits), whole, "{index}");
                }
            }
        }
    }

    fn span(start: usize, end: Option<usize>) -> Span {
        Span { start, end }
    }

    #[test]
    fn ranges_are_sorted_and_joined() {
        let cases: [(&[Span], &[Span]); 5] = [
            (&[], &[]),
            (
                &[span(5, Some(9)), span(1, Some(2))],
                &[span(1, Some(2)), span(5, Some(9))],
            ),
            // Those that follow each other are one, as nothing is between them.
            (&[span(1, Some(4)), span(5, Some(9))], &[span(1, Some(9))]),
            (&[span(1, Some(9)), span(2, Some(3))], &[span(1, Some(9))]),
            (
                &[span(1, Some(2)), span(4, None), span(8, Some(9))],
                &[span(1, Some(2)), span(4, None)],
            ),
        ];
        for (given, expected) in cases {
            assert_eq!(in_order(given), expected);
        }
    }

    #[test]
    fn several_ranges_are_read_in_one_pass() {
        let text: String = (1..=30).map(|n| format!("line {n}\r\n")).collect();
        let spans = [span(2, Some(3)), span(7, Some(7)), span(28, None)];
        let read = |pieces: &[&str]| {
            let mut scanner = Scanner::new(&spans, 1, Budget::new(&config(1000, 300)), false);
            pieces.iter().for_each(|piece| scanner.push(piece));
            assert_eq!(scanner.finish(), 30);
            scanner.lines.iter().map(|line| line.n).collect::<Vec<_>>()
        };
        let expected = [2, 3, 7, 28, 29, 30];
        assert_eq!(read(&[&text]), expected);
        for index in 0..=text.len() {
            let (a, b) = text.split_at(index);
            assert_eq!(read(&[a, b]), expected, "{index}");
        }
    }

    #[test]
    fn only_the_head_of_a_long_line_is_held() {
        let piece = "x".repeat(1000);
        for selection in [ALL, Selection::Column { line: 1, col: 500 }] {
            let mut scanner = scanner(selection, &config(100, 300));
            for _ in 0..1000 {
                scanner.push(&piece);
                assert!(scanner.head.len() <= 300);
            }
            scanner.finish();
            let line = &scanner.lines[0];
            let skipped = scanner.col - 1;
            assert_eq!(skipped + line.text.len() + line.truncated_chars, 1_000_000);
        }
    }
}
