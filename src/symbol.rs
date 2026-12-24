//! Prints one symbol, found by its name.

use std::ffi::OsString;
use std::fmt::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::budget::{Budget, elide_middle};
use crate::config::{Config, Overrides};
use crate::content::Content;
use crate::errors::{Lines, Unparsed};
use crate::language::Language;
use crate::model::{Envelope, Error, ErrorCode};
use crate::outline::{Entry, entries, push_entries};
use crate::reader::{self, ReadData, Reading, Span, encoding_cell, header_path};
use crate::reader::{line_range, plural, push_end_of_code, truncation_note};
use crate::resume::{command_line, json_args, operand, outline_args};
use crate::similar;
use crate::syntax::{self, Kind, Outline, Symbol};

const MAX_SUGGESTIONS: usize = 5;
/// Header and hints share 500 characters.
const MAX_HEADER_NAME: usize = 120;
const MAX_DECLARATIONS: usize = 5;

/// The `data` object of `ard symbol --json`: that of `read`, and the symbol.
#[derive(Debug, Serialize)]
pub struct SymbolData {
    pub language: &'static str,
    /// The grammar did not understand all of the file, so other symbols may be
    /// missing.
    pub partial: bool,
    /// Where that is, up to 20 places.
    pub unparsed: Vec<Lines>,
    pub more_unparsed: usize,
    pub symbol: Position,
    /// Where else the symbol is declared without its body.
    pub declarations: Vec<Lines>,
    #[serde(flatten)]
    pub text: ReadData,
}

#[derive(Debug, Serialize)]
pub struct Position {
    pub kind: Kind,
    pub name: String,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug)]
pub struct Extract {
    language: Language,
    unparsed: Unparsed,
    symbol: Position,
    declarations: Vec<Lines>,
    reading: Reading,
}

/// The `data` object when no single symbol was found.
#[derive(Debug, Serialize)]
pub struct Choices {
    pub path: String,
    pub partial: bool,
    pub unparsed: Vec<Lines>,
    pub more_unparsed: usize,
    /// Symbols that have the name. `--line` tells them apart.
    pub candidates: Vec<Entry>,
    /// Similar names, if none has it.
    pub suggestions: Vec<String>,
    #[serde(skip)]
    left_out: usize,
    /// The command that was run, up to the name. Selects a candidate, too.
    #[serde(skip)]
    command: Vec<OsString>,
    #[serde(skip)]
    file: PathBuf,
}

#[derive(Debug)]
pub struct NotFound {
    pub error: Error,
    /// `None` if the file could not be searched.
    pub choices: Option<Box<Choices>>,
}

impl From<Error> for NotFound {
    fn from(error: Error) -> Self {
        Self {
            error,
            choices: None,
        }
    }
}

/// `line` selects the innermost symbol with the name that holds the line.
pub fn symbol(
    path: &Path,
    name: &str,
    line: Option<usize>,
    config: &Config,
) -> Result<Extract, NotFound> {
    let mut content = Content::open(path)?;
    let source = syntax::parse_content(path, &mut content)?;
    let One {
        symbol,
        declarations,
    } = one(
        &source,
        path,
        name,
        line,
        &["ard".into(), "symbol".into(), operand(path)],
        config,
    )?;
    let span = Span {
        start: symbol.start,
        end: Some(symbol.end),
    };
    Ok(Extract {
        language: source.language,
        unparsed: source.unparsed.clone(),
        declarations,
        symbol: Position::of(symbol),
        reading: reader::read_lines(path, &mut content, span, config)?,
    })
}

/// The symbol that a name stands for.
pub(crate) struct One<'a> {
    pub symbol: &'a Symbol,
    pub declarations: Vec<Lines>,
}

/// Finds one symbol in a file. Otherwise, the error has something to choose
/// from. `command` is what was run, up to the name.
pub(crate) fn one<'a>(
    source: &'a Outline,
    path: &Path,
    name: &str,
    line: Option<usize>,
    command: &[OsString],
    config: &Config,
) -> Result<One<'a>, NotFound> {
    let query = Name::new(name, source.language);
    let Found { matches, selected } = find(&source.symbols, &query, line);
    let choices = |candidates: &[&Symbol], suggestions: Vec<String>| {
        let shown = entries(
            candidates.iter().copied(),
            &source.text,
            &mut Budget::new(config),
        );
        Some(Box::new(Choices {
            path: path.to_string_lossy().into_owned(),
            partial: !source.unparsed.is_empty(),
            unparsed: source.unparsed.lines.clone(),
            more_unparsed: source.unparsed.more,
            left_out: candidates.len() - shown.len(),
            candidates: shown,
            suggestions,
            command: command.to_vec(),
            file: path.to_owned(),
        }))
    };
    let shown_path = path.display();
    if matches.is_empty() {
        let names = source.symbols.iter();
        let names = names.filter(|symbol| symbol.kind != Kind::Block);
        let names = names.map(|symbol| symbol.name.as_str());
        let similar = similar::closest_names(query.last(), names, MAX_SUGGESTIONS);
        let mut message = format!("no symbol '{name}' in '{shown_path}'");
        if !source.unparsed.is_empty() {
            let lines = source.unparsed.describe();
            message += &format!(", but {lines} could not be parsed, which can hide symbols");
        }
        return Err(NotFound {
            error: Error::new(ErrorCode::NotFound, message),
            choices: choices(&[], similar.into_iter().map(str::to_owned).collect()),
        });
    }
    let (Some(first), Some(last)) = (selected.first(), selected.last()) else {
        let line = line.unwrap_or_default();
        return Err(NotFound {
            error: Error::new(
                ErrorCode::NotFound,
                format!("no symbol '{name}' in '{shown_path}' holds line {line}"),
            ),
            choices: choices(&matches, Vec::new()),
        });
    };
    // Several on the same lines, as in minified code, print the same.
    let same_lines = |symbol: &&Symbol| (symbol.start, symbol.end) == (last.start, last.end);
    if !selected.iter().all(same_lines) {
        return Err(NotFound {
            error: Error::new(
                ErrorCode::Ambiguous,
                format!(
                    "'{name}' is the name of {} in '{shown_path}'",
                    plural(selected.len(), "symbol")
                ),
            ),
            choices: choices(&selected, Vec::new()),
        });
    }
    let declarations = matches.iter().filter(|other| {
        other.is_declaration && other.name == first.name && other.start != first.start
    });
    Ok(One {
        symbol: first,
        declarations: declarations
            .map(|other| Lines {
                start: other.start,
                end: other.end,
            })
            .collect(),
    })
}

/// The symbols that go by a name.
#[derive(Debug)]
pub struct Found<'a> {
    /// All that have the name.
    pub matches: Vec<&'a Symbol>,
    /// Those that can be meant. More than one if the name is ambiguous.
    pub selected: Vec<&'a Symbol>,
}

/// Looks among the symbols of one file. `line` selects the innermost symbol
/// with the name that holds the line.
pub fn find<'a>(symbols: &'a [Symbol], query: &Name, line: Option<usize>) -> Found<'a> {
    let mut matches: Vec<&Symbol> = symbols
        .iter()
        .filter(|symbol| symbol.kind != Kind::Block && query.matches(&symbol.name))
        .collect();
    let holds = |symbol: &&Symbol| line.is_none_or(|line| symbol.holds(line));
    if !matches.iter().any(holds) {
        // The parts of long functions, which the outline lists as well.
        let blocks = symbols.iter();
        let blocks = blocks.filter(|symbol| symbol.kind == Kind::Block);
        matches.extend(blocks.filter(|block| query.matches(&block.name)));
    }
    let selected = match line {
        Some(line) => innermost(&matches, line),
        None => without_secondary(&matches),
    };
    Found { matches, selected }
}

/// A name to look for, with `.` between its parts.
#[derive(Debug)]
pub struct Name {
    text: String,
    /// Given as `::open`: nothing may stand before it.
    is_absolute: bool,
}

impl Name {
    pub fn new(name: &str, language: Language) -> Self {
        let mut text = name.trim().replace("::", ".");
        if language == Language::Ruby {
            // As in `Reader#open`.
            text = text.replace('#', ".");
        }
        let is_absolute = text.starts_with('.');
        Self {
            text: text.trim_start_matches('.').to_owned(),
            is_absolute,
        }
    }

    /// Whether a symbol of this qualified name is meant.
    pub fn matches(&self, name: &str) -> bool {
        let name = name.replace("::", ".");
        let before = name.strip_suffix(self.text.as_str());
        !self.text.is_empty()
            && before.is_some_and(|before| {
                before.is_empty() || (!self.is_absolute && before.ends_with('.'))
            })
    }

    /// The part after the last `.`.
    pub fn last(&self) -> &str {
        self.text.rsplit('.').next().unwrap_or_default()
    }
}

/// The smallest symbols that hold the line.
fn innermost<'a>(matches: &[&'a Symbol], line: usize) -> Vec<&'a Symbol> {
    let holding = matches.iter().filter(|symbol| symbol.holds(line));
    let length = |symbol: &&Symbol| symbol.end - symbol.start;
    let smallest = holding.clone().map(&length).min();
    holding
        .filter(|symbol| Some(length(symbol)) == smallest)
        .copied()
        .collect()
}

/// Leaves out what only goes along with another match: the impl blocks, the
/// extensions and the constructors of a type, and declarations of something that is defined.
fn without_secondary<'a>(matches: &[&'a Symbol]) -> Vec<&'a Symbol> {
    let is_addition = |symbol: &Symbol| matches!(symbol.kind, Kind::Impl | Kind::Extension);
    let is_secondary = |symbol: &Symbol| {
        let owner = symbol.name.rsplit_once("::");
        matches.iter().any(|other| {
            (is_addition(symbol) && !is_addition(other))
                || (symbol.is_declaration && !other.is_declaration && other.name == symbol.name)
                || owner.is_some_and(|(owner, name)| {
                    other.name == owner && owner.rsplit("::").next() == Some(name)
                })
        })
    };
    let primary = matches.iter().filter(|symbol| !is_secondary(symbol));
    primary.copied().collect()
}

impl Extract {
    /// Text output: header, numbered lines, then a command for hidden text.
    pub fn to_text(&self, path: &Path, limits: &Overrides) -> String {
        let (symbol, data) = (&self.symbol, &self.reading.data);
        let name = elide_middle(&symbol.name, MAX_HEADER_NAME);
        let of = if data.end < symbol.end {
            format!(" of {}-{}", symbol.start, symbol.end)
        } else {
            String::new()
        };
        let mut out = format!(
            "{}:{}{of} | {} {name}{}{}{}\n",
            header_path(&data.path),
            line_range(data.start, data.end),
            symbol.kind.name(),
            encoding_cell(&data.encoding, data.encoding_guessed, data.replacements),
            self.unparsed.header_note(),
            truncation_note(!self.reading.hidden.is_empty()),
        );
        self.reading.push_body(&mut out, path, limits);
        if !self.declarations.is_empty() {
            if self.reading.hidden.is_empty() {
                push_end_of_code(&mut out, limits);
            }
            let shown = self.declarations.iter().take(MAX_DECLARATIONS);
            let lines: Vec<String> = shown
                .map(|lines| format!("{}-{}", lines.start, lines.end))
                .collect();
            let more = match self.declarations.len() - lines.len() {
                0 => String::new(),
                more => format!(" and {more} more"),
            };
            let _ = writeln!(out, "also declared at: {}{more}", lines.join(", "));
        }
        out
    }

    pub fn to_envelope(self, path: &Path, limits: &Overrides) -> Envelope<SymbolData> {
        let next = self.reading.hidden.first();
        let next = next.map(|next| next.args(path, limits));
        let data = SymbolData {
            language: self.language.name(),
            partial: !self.unparsed.is_empty(),
            unparsed: self.unparsed.lines,
            more_unparsed: self.unparsed.more,
            symbol: self.symbol,
            declarations: self.declarations,
            text: self.reading.data,
        };
        let envelope = Envelope::success("symbol", data);
        match next {
            Some(args) => envelope.truncated(json_args(&args)),
            None => envelope,
        }
    }
}

impl Position {
    pub(crate) fn of(symbol: &Symbol) -> Self {
        Self {
            kind: symbol.kind,
            name: symbol.name.clone(),
            start: symbol.start,
            end: symbol.end,
        }
    }
}

impl Choices {
    /// Selects one of several symbols with the same name.
    fn select_args(&self, name: &str, line: usize) -> Vec<OsString> {
        let mut args = self.command.clone();
        args.extend([name.into(), "--line".into()]);
        args.push(line.to_string().into());
        args
    }

    /// What follows the error message in text output.
    pub fn to_text(&self, name: &str) -> String {
        let mut out = String::new();
        push_entries(&mut out, &self.candidates);
        if !self.suggestions.is_empty() {
            let _ = writeln!(out, "similar: {}", self.suggestions.join(", "));
        }
        if let Some(first) = self.candidates.first()
            && let Some(command) = command_line(&self.select_args(name, first.start))
        {
            let _ = writeln!(out, "select one: {command}");
        }
        if (self.left_out > 0 || self.candidates.is_empty())
            && let Some(command) = command_line(&outline_args(&self.file))
        {
            let left_out = match self.left_out {
                0 => String::new(),
                count => format!("{count} more | "),
            };
            let _ = writeln!(out, "{left_out}all symbols: {command}");
        }
        out
    }

    pub fn to_envelope(self, command: &'static str, error: Error) -> Envelope<Self> {
        let is_truncated = self.left_out > 0;
        let outline = outline_args(&self.file);
        let envelope = Envelope::failure_with(command, error, self);
        if is_truncated {
            envelope.truncated(json_args(&outline))
        } else {
            envelope
        }
    }
}
