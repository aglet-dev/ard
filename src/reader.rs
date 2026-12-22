//! Reads a range of lines, or the rest of one line, within the budget.
//!
//! The file is streamed. Only the text that will be shown is kept, so memory
//! does not grow with the file or with its longest line.

use std::fmt::Write;
use std::fs::{self, File};
use std::io;
use std::path::Path;

use serde::Serialize;

use crate::budget::{Budget, ClippedLine, elide_middle};
use crate::config::{Config, Overrides};
use crate::encoding;
use crate::language::Language;
use crate::model::{Envelope, Error, ErrorCode};
use crate::resume::{self, Resume, command_line, json_args};
use crate::syntax;

/// Header and hints share 500 characters, not counting paths in commands.
pub(crate) const MAX_HEADER_PATH: usize = 120;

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

/// The `data` object of `ard read --json`.
#[derive(Debug, Serialize)]
pub struct ReadData {
    /// The path as given; bytes that are not Unicode are replaced.
    pub path: String,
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

#[derive(Debug, Serialize)]
pub struct Line {
    pub n: usize,
    pub text: String,
    pub truncated_chars: usize,
}

#[derive(Debug)]
pub struct Reading {
    pub data: ReadData,
    /// Every place where requested text was left out. Lines that were not
    /// reached come first, then the ends of long lines.
    pub hidden: Vec<Resume>,
    /// `ard outline` can be used on the file.
    has_outline: bool,
}

pub fn read(path: &Path, selection: Selection, config: &Config) -> Result<Reading, Error> {
    let usage = |message| Err(Error::new(ErrorCode::Usage, message));
    if let Selection::Lines {
        start,
        end: Some(end),
    } = selection
        && end < start
    {
        return usage(format!("end line {end} is before start line {start}"));
    }

    let failed = |error| cannot_read(path, &error);
    let mut file = open(path).map_err(failed)?;
    let Some(mut encoding) = encoding::sniff(&mut file).map_err(failed)? else {
        return Err(binary(path));
    };
    let mut scan = |selection| {
        let mut scanner = Scanner::new(selection, config);
        let mut decoded = encoding::decode(&mut file, encoding, |text| scanner.push(text));
        if let Ok(None) = decoded {
            encoding = encoding::identify(&mut file)?;
            scanner = Scanner::new(selection, config);
            decoded = encoding::decode(&mut file, encoding, |text| scanner.push(text));
        }
        let replacements = decoded?.unwrap_or_default();
        let total_lines = scanner.finish();
        Ok((scanner, replacements, total_lines))
    };
    let selection = match selection {
        Selection::Last { count } => {
            let nothing = Selection::Lines {
                start: usize::MAX,
                end: None,
            };
            let (_, _, total_lines) = scan(nothing).map_err(failed)?;
            Selection::Lines {
                start: total_lines.saturating_sub(count) + 1,
                end: None,
            }
        }
        known => known,
    };
    let (scanner, replacements, total_lines) = scan(selection).map_err(failed)?;

    let (start, col) = (scanner.start, scanner.col);
    // Line 1 of an empty file is where reading it starts, not past its end.
    if start > total_lines.max(1) {
        let lines = plural(total_lines, "line");
        return usage(format!(
            "start line {start} is past the end of '{}', which has {lines}",
            path.display()
        ));
    }
    if let Some(length) = scanner.too_short {
        let columns = plural(length, "column");
        return usage(format!(
            "column {col} is past the end of line {start}, which has {columns}"
        ));
    }

    let not_reached = scanner.refused.map(|start| Resume::Line {
        start,
        end: scanner.requested_end,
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
    Ok(Reading {
        data: ReadData {
            path: path.to_string_lossy().into_owned(),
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
        has_outline,
    })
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

pub(crate) fn truncation_note(is_truncated: bool) -> &'static str {
    if is_truncated {
        "truncated"
    } else {
        "not truncated"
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

fn line_prefix(n: usize) -> String {
    format!("{n:>4} | ")
}

impl Reading {
    /// Text output: header, numbered lines, then a command for hidden text.
    pub fn to_text(&self, path: &Path, limits: &Overrides) -> String {
        let mut out = self.header();
        out.push('\n');
        self.push_body(&mut out, path, limits);
        let stopped = matches!(self.hidden.first(), Some(Resume::Line { .. }));
        if stopped
            && self.has_outline
            && let Some(command) = command_line(&resume::outline_args(path))
        {
            let _ = writeln!(out, "outline: {command}");
        }
        out
    }

    /// The numbered lines, and the commands for hidden text.
    pub(crate) fn push_body(&self, out: &mut String, path: &Path, limits: &Overrides) {
        for line in &self.data.lines {
            *out += &line_prefix(line.n);
            let shown = ClippedLine {
                text: &line.text,
                truncated_chars: line.truncated_chars,
            };
            let _ = writeln!(out, "{shown}");
        }
        self.push_hints(out, path, limits);
    }

    pub fn to_envelope(self, path: &Path, limits: &Overrides) -> Envelope<ReadData> {
        let next = self.hidden.first().map(|next| next.args(path, limits));
        let envelope = Envelope::success("read", self.data);
        match next {
            Some(args) => envelope.truncated(json_args(&args)),
            None => envelope,
        }
    }

    fn header(&self) -> String {
        let data = &self.data;
        let total = data.total_lines;
        let range = match &data.lines[..] {
            [] => "empty file".to_owned(),
            [line] if data.col > 1 => {
                let last = data.col - 1 + line.text.chars().count();
                format!(
                    "line {} of {total}, columns {}-{last} of {}",
                    line.n,
                    data.col,
                    last + line.truncated_chars
                )
            }
            _ => format!("lines {}-{} of {total}", data.start, data.end),
        };
        format!(
            "{} | {range} | {} remaining | {} | {}",
            header_path(&data.path),
            data.remaining_lines,
            encoding_note(&data.encoding, data.encoding_guessed, data.replacements),
            truncation_note(!self.hidden.is_empty()),
        )
    }

    /// Prints the next command and, when lines were cut, how to read the rest
    /// of the first one. The others are marked in place and only counted here.
    fn push_hints(&self, out: &mut String, path: &Path, limits: &Overrides) {
        let mut cut_shown = false;
        for (index, hidden) in self.hidden.iter().enumerate() {
            if cut_shown {
                let others = plural(self.hidden.len() - index, "more line");
                let _ = writeln!(out, "cut at the same column: {others}");
                break;
            }
            let label = match hidden {
                Resume::Column { line, .. } if index > 0 => format!("rest of line {line}"),
                _ => "next".to_owned(),
            };
            cut_shown = matches!(hidden, Resume::Column { .. });
            if let Some(command) = command_line(&hidden.args(path, limits)) {
                let _ = writeln!(out, "{label}: {command}");
            }
        }
    }
}

/// Receives the decoded text in pieces of any size, counts the lines and keeps
/// the selected ones.
struct Scanner {
    budget: Budget,
    start: usize,
    end: usize,
    requested_end: Option<usize>,
    col: usize,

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
    fn new(selection: Selection, config: &Config) -> Self {
        let (budget, start, end, requested_end, col) = match selection {
            Selection::Lines { start, end } => {
                let last = end.unwrap_or(usize::MAX);
                (Budget::new(config), start, last, end, 1)
            }
            Selection::Column { line, col } => {
                (Budget::without_line_limit(config), line, line, None, col)
            }
            Selection::Last { .. } => unreachable!("read() turns it into Lines"),
        };
        Self {
            head_room: budget.head_chars(),
            budget,
            start,
            end,
            requested_end,
            col,
            line: 1,
            line_open: false,
            held_cr: false,
            skip: col - 1,
            head: String::new(),
            dropped: 0,
            lines: Vec::new(),
            refused: None,
            too_short: None,
        }
    }

    fn is_selected(&self) -> bool {
        self.refused.is_none() && (self.start..=self.end).contains(&self.line)
    }

    fn push(&mut self, mut text: &str) {
        if text.is_empty() {
            return;
        }
        self.line_open = !text.ends_with('\n');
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
        }
        while self.is_selected() {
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
        let prefix = line_prefix(self.line).len();
        match self.budget.admit_head(prefix, &self.head, self.dropped) {
            Some(shown) => self.lines.push(Line {
                n: self.line,
                text: shown.text.to_owned(),
                truncated_chars: shown.truncated_chars,
            }),
            None => self.refused = Some(self.line),
        }
        self.line += 1;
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
        };
        Config::resolve(&overrides, OnInvalid::Reject, |_| None).unwrap()
    }

    fn scan(pieces: &[&str], selection: Selection, config: &Config) -> (Vec<String>, usize) {
        let mut scanner = Scanner::new(selection, config);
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

    #[test]
    fn only_the_head_of_a_long_line_is_held() {
        let piece = "x".repeat(1000);
        for selection in [ALL, Selection::Column { line: 1, col: 500 }] {
            let mut scanner = Scanner::new(selection, &config(100, 300));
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
