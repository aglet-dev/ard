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
    #[serde(skip)]
    noun: &'static str,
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
    let noun = source.language.noun();
    let Found { matches, selected } = find(&source.symbols, &query, line);
    let choices = |candidates: &[&Symbol], suggestions: Vec<String>| {
        let shown = entries(
            candidates.iter().copied(),
            &source.text,
            &mut Budget::new(config),
            true,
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
            noun,
        }))
    };
    let shown_path = path.display();
    if matches.is_empty() {
        let names = source.symbols.iter();
        let names = names.filter(|symbol| symbol.kind != Kind::Block);
        let names = names.map(|symbol| symbol.name.as_str());
        let similar = similar::closest_names(query.last(), names, MAX_SUGGESTIONS);
        let mut message = format!("no {noun} '{name}' in '{shown_path}'");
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
                format!("no {noun} '{name}' in '{shown_path}' holds line {line}"),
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
                    plural(selected.len(), noun)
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
    let whole = symbols.iter().filter(|symbol| symbol.kind != Kind::Block);
    let mut matches = query.among(whole, |symbol| &symbol.name);
    let holds = |symbol: &&Symbol| line.is_none_or(|line| symbol.holds(line));
    if !matches.iter().any(holds) {
        // The parts of long functions, which the outline lists as well.
        let blocks = symbols.iter();
        let blocks = blocks.filter(|symbol| symbol.kind == Kind::Block);
        matches.extend(query.among(blocks, |block| &block.name));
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
    /// How a section of Markdown may be called, if that is what is looked for:
    /// as given, and without inline markup.
    titles: Option<[String; 2]>,
}

impl Name {
    pub fn new(name: &str, language: Language) -> Self {
        let mut text = name.trim().replace("::", ".");
        if language == Language::Ruby {
            // As in `Reader#open`.
            text = text.replace('#', ".");
        }
        let is_absolute = text.starts_with('.');
        let mut titles = None;
        if language.is_markdown() {
            // A `.` is a part of the heading.
            name.trim().trim_start_matches("::").clone_into(&mut text);
            titles = Some([text.clone(), without_markup(&text)]);
        }
        Self {
            text: text.trim_start_matches('.').to_owned(),
            is_absolute: is_absolute && (titles.is_none() || name.trim().starts_with("::")),
            titles,
        }
    }

    /// Those of the items that are meant, going by their qualified names. Only
    /// the best matches count: a section can be named in part.
    pub fn among<T>(&self, items: impl Iterator<Item = T>, name_of: impl Fn(&T) -> &str) -> Vec<T> {
        let ranked = items.filter_map(|item| Some((self.rank(name_of(&item))?, item)));
        let ranked: Vec<(usize, T)> = ranked.collect();
        let best = ranked.iter().map(|(rank, _)| *rank).min();
        let ranked = ranked.into_iter();
        let ranked = ranked.filter(|(rank, _)| Some(*rank) == best);
        ranked.map(|(_, item)| item).collect()
    }

    /// 0 for the very name. Sections are also found ignoring case, and at last
    /// by how their headings start, such as `2.3` for `2.3 Names`.
    fn rank(&self, name: &str) -> Option<usize> {
        let Some(titles) = &self.titles else {
            return self.ends(name).then_some(0);
        };
        let ranks = titles.iter().filter(|title| !title.is_empty());
        let ranks = ranks.filter_map(|title| {
            let is_end = |name: &str, title: &str| {
                let before = name.strip_suffix(title);
                before.is_some_and(|before| {
                    before.is_empty() || (!self.is_absolute && before.ends_with("::"))
                })
            };
            if is_end(name, title) {
                return Some(0);
            }
            let (name, title) = (name.to_lowercase(), title.to_lowercase());
            if is_end(&name, &title) {
                return Some(1);
            }
            let parts: Vec<&str> = name.split("::").collect();
            let wanted: Vec<&str> = title.split("::").collect();
            let fits = if self.is_absolute {
                parts.len() == wanted.len()
            } else {
                parts.len() >= wanted.len()
            };
            let mut pairs = parts.iter().rev().zip(wanted.iter().rev());
            (fits && pairs.all(|(part, wanted)| starts_heading(part, wanted))).then_some(2)
        });
        ranks.min()
    }

    /// Whether a symbol of this qualified name is meant. For sections, see
    /// `among`.
    pub fn matches(&self, name: &str) -> bool {
        self.rank(name) == Some(0)
    }

    fn ends(&self, name: &str) -> bool {
        let name = name.replace("::", ".");
        let before = name.strip_suffix(self.text.as_str());
        !self.text.is_empty()
            && before.is_some_and(|before| {
                before.is_empty() || (!self.is_absolute && before.ends_with('.'))
            })
    }

    /// The part after the last `.`.
    pub fn last(&self) -> &str {
        match &self.titles {
            Some([_, title]) => title.rsplit("::").next().unwrap_or_default(),
            None => self.text.rsplit('.').next().unwrap_or_default(),
        }
    }
}

/// Each part of a section's name as it is listed, if it was given as it is
/// written in the file.
fn without_markup(name: &str) -> String {
    #[cfg(feature = "markdown")]
    return name
        .split("::")
        .map(crate::markdown::title_of)
        .collect::<Vec<_>>()
        .join("::");
    #[cfg(not(feature = "markdown"))]
    name.to_owned()
}

/// Whether a heading starts with these words or this number: `2.3` starts
/// `2.3 Names` and `[2.3] - 2024`, and neither `2.3.1` nor `2.30`.
fn starts_heading(heading: &str, start: &str) -> bool {
    let after = |heading: &str| heading.strip_prefix(start).map(str::to_owned);
    let rest = after(heading).or_else(|| after(heading.strip_prefix('[')?));
    let Some(rest) = rest.filter(|_| !start.is_empty()) else {
        return false;
    };
    let mut rest = rest.chars();
    match rest.next() {
        Some('.') => rest.next().is_none_or(char::is_whitespace),
        Some(next) => !next.is_alphanumeric() && !matches!(next, '-' | '_'),
        None => true,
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
            // Headings can hold commas, and quotes make one ready for use.
            let shown = self.suggestions.iter().map(|name| match self.noun {
                "section" => command_line(&[name.into()]).unwrap_or_else(|| name.clone()),
                _ => name.clone(),
            });
            let shown: Vec<String> = shown.collect();
            let _ = writeln!(out, "similar: {}", shown.join(", "));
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
            let _ = writeln!(out, "{left_out}all {}s: {command}", self.noun);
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
