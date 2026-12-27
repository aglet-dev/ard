//! Reads several files, or several parts of a file, within one budget.
//!
//! A place is written as `src/a.rs:10-40,80-95`, the form in which headers show
//! where lines are.

use std::ffi::{OsStr, OsString};
use std::fmt::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::budget::Budget;
use crate::config::{Config, Overrides};
use crate::history::version::Version;
use crate::language::Language;
use crate::model::{Envelope, Error, ErrorCode};
use crate::reader::{self, ReadData, Reading, Span, on_one_line, plural};
use crate::resume::{command_line, json_args, operand, push_limits};

/// A command with more places than this is not printed: `ard read src/*` can
/// leave hundreds.
const MAX_NEXT_PLACES: usize = 10;

/// A file, and which lines of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub path: PathBuf,
    /// The whole file if empty.
    pub spans: Vec<Span>,
}

impl Place {
    /// Takes `a.rs`, `a.rs:40`, `a.rs:10-40`, `a.rs:200-` and `a.rs:10-40,80-95`.
    /// Compilers print `a.rs:40:7`, of which the column is left out. A file that
    /// has such a name itself is taken as a file.
    pub fn parse(arg: &OsStr) -> Self {
        let whole = Self {
            path: arg.into(),
            spans: Vec::new(),
        };
        let Some((path, last)) = split_at_colon(arg) else {
            return whole;
        };
        let exists = |path: &OsStr| from_git_bash(path).symlink_metadata().is_ok();
        let (path, spans) = match line_before_column(path, last) {
            Some((file, line)) if !exists(path) => (file, vec![line]),
            _ => match parse_spans(last) {
                Some(spans) => (path, spans),
                None => return whole,
            },
        };
        if exists(arg) {
            return whole;
        }
        Self {
            path: from_git_bash(path),
            spans,
        }
    }

    /// The argument that `parse` takes.
    pub(crate) fn to_arg(&self) -> OsString {
        let mut arg = operand(&self.path);
        for (index, span) in self.spans.iter().enumerate() {
            arg.push(if index == 0 { ":" } else { "," });
            arg.push(match *span {
                Span { start, end: None } => format!("{start}-"),
                Span {
                    start,
                    end: Some(end),
                } => reader::line_range(start, end),
            });
        }
        arg
    }
}

/// Git Bash turns `/c/a.rs` into a Windows path before a program sees it, but
/// not `/c/a.rs:10-20`.
fn from_git_bash(path: &OsStr) -> PathBuf {
    if cfg!(windows)
        && let Some([b'/', drive, b'/', ..]) = path.as_encoded_bytes().get(..3)
        && drive.is_ascii_alphabetic()
        && let Some(text) = path.to_str()
    {
        return format!("{}:{}", char::from(*drive), &text[2..]).into();
    }
    path.into()
}

/// Git Bash takes `origin/main:.github/x.yml` for a list of paths, and turns it
/// into `origin\main;.github\x.yml`. This undoes that, unless there is a file of
/// that name.
pub fn undo_git_bash(arg: &OsStr) -> OsString {
    let list = arg.to_str().filter(|arg| {
        cfg!(windows)
            && std::env::var_os("MSYSTEM").is_some()
            && arg.contains(';')
            && !arg.contains(':')
            && Path::new(arg).symlink_metadata().is_err()
    });
    match list {
        Some(list) => list.replace(';', ":").replace('\\', "/").into(),
        None => arg.to_owned(),
    }
}

/// Splits `a.rs:40` at its last colon.
fn split_at_colon(arg: &OsStr) -> Option<(&OsStr, &str)> {
    let bytes = arg.as_encoded_bytes();
    let colon = bytes.iter().rposition(|byte| *byte == b':')?;
    let after = std::str::from_utf8(&bytes[colon + 1..]).ok()?;
    // SAFETY: the text is split right before an ASCII character.
    let before = unsafe { OsStr::from_encoded_bytes_unchecked(&bytes[..colon]) };
    (colon > 0).then_some((before, after))
}

/// The file and the line, if this is `a.rs:40` and a column. In `HEAD:40:7`, the
/// file is called `40`, so there has to be more than a word before the line.
fn line_before_column<'a>(place: &'a OsStr, column: &str) -> Option<(&'a OsStr, Span)> {
    // Some tools count columns from 0.
    let is_column = !column.is_empty() && column.bytes().all(|byte| byte.is_ascii_digit());
    let (file, line) = split_at_colon(place).filter(|_| is_column)?;
    let [span] = parse_spans(line)?[..] else {
        return None;
    };
    let is_version = || {
        // `:2:a.rs` is one side of a merge.
        !matches!(file.as_encoded_bytes(), [b':', b'0'..=b'3']) && Version::parse(file).is_some()
    };
    let path = from_git_bash(file);
    let is_file = Language::of(&path).is_some() || path.symlink_metadata().is_ok() || is_version();
    (is_file && span.end == Some(span.start)).then_some((file, span))
}

/// `None` if this is something else, which may be part of a file name.
fn parse_spans(text: &str) -> Option<Vec<Span>> {
    let number = |text: &str| {
        let is_number = text.bytes().all(|byte| byte.is_ascii_digit());
        text.parse().ok().filter(|n| is_number && *n > 0)
    };
    let span = |text: &str| {
        let Some((start, end)) = text.split_once('-') else {
            let start = number(text)?;
            let end = Some(start);
            return Some(Span { start, end });
        };
        let start = number(start)?;
        let end = match end {
            "" => None,
            end => Some(number(end)?),
        };
        Some(Span { start, end })
    };
    text.split(',').map(span).collect()
}

/// What became of one place.
#[derive(Debug)]
enum Outcome {
    Read(Box<Reading>),
    Failed(Error),
    /// The budget was spent before.
    NotReached,
}

#[derive(Debug)]
pub struct Readings {
    files: Vec<(Place, Outcome)>,
    /// What the budget left out.
    rest: Vec<Place>,
}

/// The `data` object of `ard read --json` for more than one file.
#[derive(Debug, Serialize)]
pub struct FilesData {
    pub files: Vec<FileData>,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum FileData {
    Read {
        #[serde(flatten)]
        data: ReadData,
        /// Some of the lines that were asked for do not exist.
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<Error>,
    },
    Failed {
        path: String,
        error: Error,
    },
    NotReached {
        path: String,
        skipped: bool,
    },
}

/// Reads the places in this order until the budget is spent. One that cannot be
/// read does not keep the others from being read.
pub fn read(places: &[Place], config: &Config) -> Readings {
    let mut budget = Budget::new(config);
    let mut readings = Readings {
        files: Vec::new(),
        rest: Vec::new(),
    };
    for place in joined(places) {
        if !readings.rest.is_empty() {
            readings.rest.push(place.clone());
            readings.files.push((place, Outcome::NotReached));
            continue;
        }
        let all = [Span {
            start: 1,
            end: None,
        }];
        let spans = if place.spans.is_empty() {
            &all
        } else {
            &place.spans[..]
        };
        let outcome = match reader::read_spans(&place.path, spans, budget.clone(), config) {
            Err(error) => Outcome::Failed(error),
            Ok((reading, left)) => {
                budget = left;
                let has_text = !reading.data.lines.is_empty();
                if !reading.rest.is_empty() {
                    readings.rest.push(Place {
                        path: place.path.clone(),
                        spans: if has_text {
                            reading.rest.clone()
                        } else {
                            place.spans.clone()
                        },
                    });
                }
                if has_text || reading.rest.is_empty() {
                    Outcome::Read(Box::new(reading))
                } else {
                    Outcome::NotReached
                }
            }
        };
        readings.files.push((place, outcome));
    }
    readings
}

/// Ranges of the same file in a row are read together.
fn joined(places: &[Place]) -> Vec<Place> {
    let mut joined: Vec<Place> = Vec::new();
    for place in places {
        match joined.last_mut() {
            Some(last)
                if last.path == place.path && !last.spans.is_empty() && !place.spans.is_empty() =>
            {
                last.spans.extend(&place.spans);
            }
            _ => joined.push(place.clone()),
        }
    }
    joined
}

impl Readings {
    /// Text output: for each file a header and its lines, then the command for
    /// what was not reached.
    pub fn to_text(&self, limits: &Overrides) -> String {
        let mut out = String::new();
        for (place, outcome) in &self.files {
            if let Outcome::Read(reading) = outcome {
                reading.push_section(&mut out, &place.path, limits);
            }
        }
        let Some(first) = self.rest.first() else {
            return out;
        };
        push_next(&mut out, &self.rest, limits);
        let stopped = self
            .files
            .iter()
            .find(|(place, _)| place.path == first.path);
        if let Some((place, Outcome::Read(reading))) = stopped
            && let Some(command) = reading.outline_hint(&place.path)
        {
            let _ = writeln!(out, "outline: {command}");
        }
        out
    }

    /// What could not be read.
    pub fn errors(&self) -> impl Iterator<Item = &Error> {
        self.files.iter().filter_map(|(_, outcome)| match outcome {
            Outcome::Read(reading) => reading.past_end.as_ref(),
            Outcome::Failed(error) => Some(error),
            Outcome::NotReached => None,
        })
    }

    /// The JSON object. For several ranges of a single file, `data` is the same
    /// as for one range.
    pub fn to_json(self, limits: &Overrides) -> String {
        let has_errors = self.errors().next().is_some();
        let cut = self
            .files
            .iter()
            .find_map(|(place, outcome)| match outcome {
                Outcome::Read(reading) => {
                    let first = reading.hidden.first()?;
                    Some(first.args(&place.path, limits))
                }
                _ => None,
            });
        let next = if self.rest.is_empty() {
            cut
        } else {
            Some(args(&self.rest, limits))
        };
        let mut files: Vec<FileData> = self.files.into_iter().map(FileData::from).collect();
        if files.len() == 1 {
            return match files.remove(0) {
                FileData::Read { data, error } => finish("read", data, next, error, false),
                FileData::Failed { error, .. } => Envelope::failure(Some("read"), error).to_json(),
                FileData::NotReached { .. } => unreachable!("the first line is always shown"),
            };
        }
        finish("read", FilesData { files }, next, None, has_errors)
    }
}

fn finish<T: Serialize>(
    command: &'static str,
    data: T,
    next: Option<Vec<OsString>>,
    error: Option<Error>,
    has_errors: bool,
) -> String {
    let envelope = match error {
        Some(error) => Envelope::failure_with(command, error, data),
        None if has_errors => Envelope::partly_failed(command, data),
        None => Envelope::success(command, data),
    };
    match next {
        Some(args) => envelope.truncated(json_args(&args)),
        None => envelope,
    }
    .to_json()
}

/// Prints the command for what was not reached.
pub(crate) fn push_next(out: &mut String, rest: &[Place], limits: &Overrides) {
    if rest.is_empty() {
        return;
    }
    reader::push_end_of_code(out, limits);
    let (next, later) = rest.split_at(rest.len().min(MAX_NEXT_PLACES));
    if let Some(command) = command_line(&args(next, limits)) {
        let _ = writeln!(out, "next: {command}");
    }
    if let Some(place) = later.first() {
        let count = plural(later.len(), "more file");
        let path = on_one_line(&place.path.to_string_lossy());
        let _ = writeln!(out, "then: {count}, from {path} on");
    }
}

pub(crate) fn args(places: &[Place], limits: &Overrides) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec!["ard".into(), "read".into()];
    args.extend(places.iter().map(Place::to_arg));
    push_limits(&mut args, limits);
    if limits.raw {
        args.push("--raw".into());
    }
    if limits.no_line_numbers {
        args.push("-N".into());
    }
    args
}

impl From<(Place, Outcome)> for FileData {
    fn from((place, outcome): (Place, Outcome)) -> Self {
        let path = || place.path.to_string_lossy().into_owned();
        match outcome {
            Outcome::Read(reading) => Self::Read {
                data: reading.data,
                error: reading.past_end,
            },
            Outcome::Failed(error) => Self::Failed {
                path: path(),
                error,
            },
            Outcome::NotReached => Self::NotReached {
                path: path(),
                skipped: true,
            },
        }
    }
}

/// Lines for all files that name none themselves, as from `-s` and `-e`.
pub fn apply(places: &mut [Place], span: Span) -> Result<(), Error> {
    for place in places {
        if !place.spans.is_empty() {
            return Err(Error::new(
                ErrorCode::Usage,
                format!(
                    "'{}' already says which lines, so leave out -s, -e and -n",
                    Path::new(&place.to_arg()).display()
                ),
            ));
        }
        place.spans.push(span);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(start: usize, end: Option<usize>) -> Span {
        Span { start, end }
    }

    #[test]
    fn lines_follow_the_last_colon() {
        for (arg, path, spans) in [
            ("a.rs:40", "a.rs", vec![span(40, Some(40))]),
            ("a.rs:10-40", "a.rs", vec![span(10, Some(40))]),
            ("a.rs:200-", "a.rs", vec![span(200, None)]),
            (
                "a.rs:10-40,80,90-",
                "a.rs",
                vec![span(10, Some(40)), span(80, Some(80)), span(90, None)],
            ),
            (r"C:\a.rs:1-2", r"C:\a.rs", vec![span(1, Some(2))]),
            ("x:3:4", "x:3", vec![span(4, Some(4))]),
            ("HEAD:a.rs:40", "HEAD:a.rs", vec![span(40, Some(40))]),
            ("HEAD:3:4", "HEAD:3", vec![span(4, Some(4))]),
            (":2:3:4", ":2:3", vec![span(4, Some(4))]),
            ("a.rs:3-5:7", "a.rs:3-5", vec![span(7, Some(7))]),
        ] {
            let place = Place::parse(OsStr::new(arg));
            assert_eq!(place.path, Path::new(path), "{arg}");
            assert_eq!(place.spans, spans, "{arg}");
            assert_eq!(place.to_arg(), arg);
        }
    }

    #[test]
    fn a_column_after_the_line_is_left_out() {
        for (arg, path, line) in [
            ("a.rs:40:7", "a.rs", 40),
            // Not all count from 1.
            ("a.py:40:0", "a.py", 40),
            // A file that is there needs no known name.
            ("Cargo.lock:3:1", "Cargo.lock", 3),
            ("LICENSES/x.rs:3:1", "LICENSES/x.rs", 3),
            ("src:3:1", "src", 3),
            ("HEAD~3:Makefile:3:1", "HEAD~3:Makefile", 3),
            (
                "HEAD@{2024-01-31 10:00}:a:3:1",
                "HEAD@{2024-01-31 10:00}:a",
                3,
            ),
            (":2:Makefile:3:1", ":2:Makefile", 3),
            (r"C:\a.rs:3:1", r"C:\a.rs", 3),
        ] {
            let place = Place::parse(OsStr::new(arg));
            assert_eq!(place.path, Path::new(path), "{arg}");
            assert_eq!(place.spans, [span(line, Some(line))], "{arg}");
        }
    }

    #[test]
    fn anything_else_is_part_of_the_name() {
        for arg in [
            "a.rs", "a:b", "a:", ":3", "a:0", "a:1-0x", "a:-3", "a:1,", "a:+1", "a:1-2-3", "a: 1",
            r"C:\a.rs", "",
        ] {
            let place = Place::parse(OsStr::new(arg));
            assert_eq!(place.path, Path::new(arg));
            assert!(place.spans.is_empty(), "{arg}");
        }
    }
}
