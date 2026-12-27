//! Finds the functions and types around lines, as in `ard symbol src/a.rs:40`.
//!
//! Compilers and tests say where something went wrong by such places.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use super::{Answers, Missing, looks_like_path, read_all};
use crate::config::{Config, Overrides};
use crate::errors::Lines;
use crate::model::{Error, ErrorCode};
use crate::places::{self, Place};
use crate::reader::{Span, plural};
use crate::resume::command_line;
use crate::search::{Around, around};
use crate::symbol::{Pick, Position};
use crate::syntax::{self, Outline};

/// Lines on each side of one in a long function without parts.
const CONTEXT: usize = 20;

/// A line of a file, and how it was given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub path: PathBuf,
    pub line: usize,
}

impl Line {
    fn name(&self) -> String {
        format!("{}:{}", self.path.to_string_lossy(), self.line)
    }

    /// The lines next to this one.
    fn window(&self, last: usize) -> Lines {
        Lines {
            start: self.line.saturating_sub(CONTEXT).max(1),
            end: self.line.saturating_add(CONTEXT).min(last),
        }
    }
}

/// Whether this is a file with lines, such as `src/a.rs:40` or `src/a.rs:40:7`,
/// and not the name of a symbol.
pub fn is_place(arg: &OsStr) -> bool {
    let place = Place::parse(arg);
    let path = &place.path;
    !place.spans.is_empty() && (path.is_file() || looks_like_path(path.as_os_str()))
}

/// The lines in `src/a.rs:40,80 src/b.rs:7`.
pub fn parse(args: &[OsString]) -> Result<Vec<Line>, Error> {
    let usage = |message: String| Err(Error::new(ErrorCode::Usage, message));
    let mut lines = Vec::new();
    for arg in args {
        let shown = Path::new(arg).display();
        if !is_place(arg) {
            return usage(format!(
                "'{shown}' is no line of a file, as the first argument is; ask for lines and for \
                 names in separate commands"
            ));
        }
        let Place { path, spans } = Place::parse(arg);
        for Span { start, end } in spans {
            if end != Some(start) {
                return usage(format!(
                    "'{shown}' is a range; give single lines, as in 'ard symbol FILE:{start}', or \
                     print it with 'ard read'"
                ));
            }
            lines.push(Line {
                path: path.clone(),
                line: start,
            });
        }
    }
    Ok(lines)
}

/// Looks up what is around each line, and prints it once for all that it holds.
pub fn lookup(lines: &[Line], config: &Config) -> Result<Answers, Error> {
    let mut files: HashMap<&Path, Result<Outline, Error>> = HashMap::new();
    let mut picks: Vec<(String, Result<Pick, Missing>)> = Vec::new();
    for line in lines {
        let file = files.entry(&line.path);
        let file = file.or_insert_with(|| syntax::parse(&line.path));
        let picked = match file {
            Ok(outline) => pick(outline, line),
            Err(error) => Err(error.clone()),
        };
        let earlier = picks.iter_mut().filter_map(|(_, one)| one.as_mut().ok());
        if let Ok(pick) = &picked
            && let Some(same) = earlier.into_iter().find(|one| is_joined(one, pick))
        {
            if let (Some(all), Some(part)) = (&mut same.part, pick.part) {
                all.start = all.start.min(part.start);
                all.end = all.end.max(part.end);
            }
            continue;
        }
        let name = line.name();
        let picked = picked.map_err(|error| Missing {
            name: name.clone(),
            error,
            data: None,
        });
        picks.push((name, picked));
    }
    // One answer to several questions is still a list.
    let is_single = lines.len() == 1;
    let answers = read_all(picks.into_iter(), config)?;
    Ok(Answers {
        is_single,
        ..answers
    })
}

/// Whether the second is the same as the first, or a part of the same function
/// that meets it.
fn is_joined(one: &Pick, other: &Pick) -> bool {
    let is_same = one.path == other.path
        && (one.symbol.start, one.symbol.end) == (other.symbol.start, other.symbol.end);
    is_same
        && match (one.part, other.part) {
            (Some(one), Some(other)) => {
                other.start <= one.end.saturating_add(1) && one.start <= other.end.saturating_add(1)
            }
            _ => true,
        }
}

fn pick(source: &Outline, place: &Line) -> Result<Pick, Error> {
    let missing = |message: String| Error::new(ErrorCode::NotFound, message);
    let (line, shown) = (place.line, place.path.display());
    if line > source.total_lines {
        let count = plural(source.total_lines, "line");
        return Err(missing(format!(
            "no line {line} in '{shown}', which has {count}"
        )));
    }
    let Some(found) = around(&source.symbols, line) else {
        let Lines { start, end } = place.window(source.total_lines);
        let near = Place {
            path: place.path.clone(),
            spans: vec![Span {
                start,
                end: Some(end),
            }],
        };
        let mut message = format!(
            "no {} in '{shown}' holds line {line}",
            source.language.noun()
        );
        if !source.unparsed.is_empty() {
            let lines = source.unparsed.describe();
            message += &format!(", but {lines} could not be parsed, which can hide symbols");
        }
        if let Some(command) = command_line(&places::args(&[near], &Overrides::default())) {
            message += &format!("; what is near it: {command}");
        }
        return Err(missing(message));
    };
    let (symbol, part) = match found {
        Around::Whole(symbol) | Around::Block { block: symbol, .. } => (symbol, None),
        Around::Long(symbol) => {
            let Lines { start, end } = place.window(source.total_lines);
            let part = Lines {
                start: start.max(symbol.start),
                end: end.min(symbol.end),
            };
            (symbol, Some(part))
        }
    };
    Ok(Pick {
        path: place.path.clone(),
        language: source.language,
        unparsed: source.unparsed.clone(),
        symbol: Position::of(symbol),
        part,
        declarations: Vec::new(),
        elsewhere: Vec::new(),
    })
}
