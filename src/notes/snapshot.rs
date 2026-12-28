//! What a note remembers of the text that it is about, and where that text is now.
//!
//! A place is only told if it is certain. Where the same text could be meant in
//! several places, the note counts as changed.

use std::cell::OnceCell;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::content::Content;
use crate::document::Format;
use crate::encoding;
use crate::errors::Lines;
use crate::language::Language;
use crate::model::{Error, ErrorCode};
use crate::reader::{binary, cannot_read, plural};
use crate::syntax::{self, Kind, Outline, Structure, Symbol};

/// Of a longer text, only the fingerprint is kept.
const MAX_ORIGINAL: usize = 64 * 1024;

/// A fingerprint of lines, without their line breaks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Print(String);

impl Print {
    /// FNV-1a with 128 bits.
    fn of<'a>(parts: impl Iterator<Item = &'a [u8]>) -> Self {
        const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
        let mut hash: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
        let mut count = 0;
        for part in parts {
            for byte in part.iter().chain(b"\n") {
                hash = (hash ^ u128::from(*byte)).wrapping_mul(PRIME);
            }
            count += 1;
        }
        Self(format!("{hash:032x}-{count}"))
    }
}

/// What a note is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    Symbol,
    Lines,
}

/// The place and the text of a note when it was made.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub target: Target,
    /// The symbol, or the innermost one around the lines.
    pub symbol: Option<Named>,
    pub start: usize,
    pub end: usize,
    /// Unless it is too long.
    pub original: Option<String>,
    text: Print,
    /// The first line of the text, to look for one that was not kept.
    first: Print,
    /// The bytes of the whole file.
    file: Print,
    before: Print,
    after: Print,
    lines_after: usize,
    /// How often the file has the text; for a symbol, among those with its name.
    copies: usize,
    /// Of a symbol: the others with its name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    others: Vec<Print>,
    /// Of lines: the symbol around them, if no other has its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    within: Option<Within>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Named {
    pub kind: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Within {
    text: Print,
    /// Lines of the symbol before those of the note.
    offset: usize,
    copies: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Same,
    Moved,
    Changed,
    Missing,
}

impl State {
    pub fn is_outdated(self) -> bool {
        matches!(self, Self::Changed | Self::Missing)
    }
}

/// What has become of the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub state: State,
    /// Where it is now, or what has taken its place. `None` if that is not certain.
    pub now: Option<Lines>,
    /// Says more, if there is no place.
    pub reason: Option<String>,
}

impl Found {
    fn changed(now: Option<Lines>, reason: Option<String>) -> Self {
        Self {
            state: State::Changed,
            now,
            reason,
        }
    }

    pub fn missing(reason: String) -> Self {
        Self {
            state: State::Missing,
            now: None,
            reason: Some(reason),
        }
    }
}

/// A file as it is now.
pub struct Source {
    path: PathBuf,
    bytes: Vec<u8>,
    print: Print,
    text: String,
    lines: Vec<Range<usize>>,
    outline: OnceCell<Result<Outline, Error>>,
}

impl Source {
    pub fn read(path: &Path) -> Result<Self, Error> {
        let failed = |error| cannot_read(path, &error);
        let content = Content::on_disk(path)?;
        if content.size().map_err(failed)? > syntax::MAX_BYTES {
            let path = path.display();
            let message = format!("'{path}' is over 10 MB, the limit for notes");
            return Err(Error::new(ErrorCode::Io, message));
        }
        let bytes = fs::read(path).map_err(failed)?;
        let format = Format::of(path, &mut std::io::Cursor::new(&bytes)).map_err(failed)?;
        if let Some(format) = format {
            // What `ard read` shows of them are not lines of the file.
            let message = format!(
                "'{}' is a {}; notes are about lines of plain text",
                path.display(),
                format.name()
            );
            return Err(Error::new(ErrorCode::Usage, message));
        }
        let (text, ..) = encoding::decode_bytes(&bytes).ok_or_else(|| binary(path))?;
        let mut lines = Vec::new();
        let mut start = 0;
        for line in text.split_inclusive('\n') {
            // A checkout with other line breaks has the same text.
            let content = line.strip_suffix('\n').unwrap_or(line);
            let content = content.strip_suffix('\r').unwrap_or(content);
            lines.push(start..start + content.len());
            start += line.len();
        }
        Ok(Self {
            path: path.to_owned(),
            print: Print::of([&bytes[..]].into_iter()),
            bytes,
            text,
            lines,
            outline: OnceCell::new(),
        })
    }

    pub fn total(&self) -> usize {
        self.lines.len()
    }

    /// Lines of the file, of which `lines` has to have at least one.
    pub fn part(&self, lines: Lines) -> Vec<&str> {
        self.slice(lines.start - 1..lines.end)
    }

    fn slice(&self, range: Range<usize>) -> Vec<&str> {
        let lines = self.lines[range].iter();
        lines.map(|line| &self.text[line.clone()]).collect()
    }

    fn print(&self, range: Range<usize>) -> Print {
        let lines = self.lines[range].iter();
        Print::of(lines.map(|line| self.text[line.clone()].as_bytes()))
    }

    fn print_of(&self, lines: Lines) -> Print {
        self.print(lines.start - 1..lines.end)
    }

    pub fn outline(&self) -> Result<&Outline, Error> {
        let parse = || {
            let mut content = Content::memory(self.bytes.clone());
            syntax::parse_content(&self.path, &mut content)
        };
        self.outline
            .get_or_init(parse)
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Symbols with exactly this name, one for the same lines.
    fn named(&self, name: &str) -> Result<Vec<(Kind, Lines)>, Error> {
        let outline = self.outline()?;
        let found;
        let symbols = match &outline.tree {
            // Not all of them are listed as symbols.
            Structure::Data(parts) => {
                found = parts.find(&outline.text, name);
                &found
            }
            _ => &outline.symbols,
        };
        let mut named: Vec<(Kind, Lines)> = Vec::new();
        for symbol in symbols.iter().filter(|symbol| symbol.name == name) {
            let one = (symbol.kind, self.lines_of(symbol));
            if !named.contains(&one) {
                named.push(one);
            }
        }
        Ok(named)
    }

    fn lines_of(&self, symbol: &Symbol) -> Lines {
        let end = symbol.end.clamp(1, self.total().max(1));
        Lines {
            start: symbol.start.clamp(1, end),
            end,
        }
    }

    /// The innermost symbol around lines, if the language is known.
    fn around(&self, lines: Lines) -> Option<&Symbol> {
        Language::with_symbols(&self.path).ok()?;
        let symbols = self.outline().ok()?.symbols.iter().rev();
        let holding = symbols.filter(|symbol| {
            symbol.kind != Kind::Block && symbol.holds(lines.start) && symbol.holds(lines.end)
        });
        holding.min_by_key(|symbol| symbol.end - symbol.start)
    }

    /// Where a text of `length` lines starts, looked for in some of the lines.
    fn places(&self, length: usize, within: Lines, is_text: impl Fn(usize) -> bool) -> Vec<Lines> {
        let last = (within.end + 1).saturating_sub(length);
        let starts = (within.start..=last).filter(|start| is_text(start - 1));
        let lines = starts.map(|start| Lines {
            start,
            end: start + length - 1,
        });
        lines.collect()
    }

    fn all(&self) -> Lines {
        Lines {
            start: 1,
            end: self.total(),
        }
    }

    /// Remembers a symbol that `ard symbol` finds under this name.
    pub fn snap_symbol(&self, kind: &str, name: &str, lines: Lines) -> Result<Snapshot, Error> {
        let text = self.print_of(lines);
        let named = self.named(name)?.into_iter();
        let others: Vec<Print> = named
            .filter(|(_, other)| *other != lines)
            .map(|(_, other)| self.print_of(other))
            .collect();
        let copies = 1 + others.iter().filter(|other| **other == text).count();
        let symbol = Named {
            kind: kind.to_owned(),
            name: name.to_owned(),
        };
        Ok(Snapshot {
            copies,
            others,
            ..self.snap(Target::Symbol, Some(symbol), lines)
        })
    }

    pub fn snap_lines(&self, lines: Lines) -> Snapshot {
        let symbol = self.around(lines);
        let named = symbol.map(|symbol| Named {
            kind: symbol.kind.name().to_owned(),
            name: symbol.name.clone(),
        });
        let snapshot = self.snap(Target::Lines, named, lines);
        let within = symbol.and_then(|symbol| {
            let around = self.lines_of(symbol);
            let all = self.named(&symbol.name).ok()?;
            only(&all, symbol.kind.name())?;
            Some(Within {
                text: self.print_of(around),
                offset: lines.start - around.start,
                copies: snapshot.places(self, around).len(),
            })
        });
        Snapshot {
            copies: snapshot.places(self, self.all()).len(),
            within,
            ..snapshot
        }
    }

    fn snap(&self, target: Target, symbol: Option<Named>, lines: Lines) -> Snapshot {
        let Lines { start, end } = lines;
        let original = self.part(lines).join("\n");
        Snapshot {
            target,
            symbol,
            start,
            end,
            original: (original.len() <= MAX_ORIGINAL).then_some(original),
            text: self.print_of(lines),
            first: self.print(start - 1..start),
            file: self.print.clone(),
            before: self.print(0..start - 1),
            after: self.print(end..self.total()),
            lines_after: self.total() - end,
            copies: 1,
            others: Vec::new(),
            within: None,
        }
    }
}

/// The symbol of this kind, if there is one.
fn only(named: &[(Kind, Lines)], kind: &str) -> Option<Lines> {
    let mut of_kind = named.iter().filter(|(other, _)| other.name() == kind);
    let (_, first) = of_kind.next()?;
    of_kind.next().is_none().then_some(*first)
}

impl Snapshot {
    pub fn length(&self) -> usize {
        self.end + 1 - self.start
    }

    fn lines(&self) -> Lines {
        Lines {
            start: self.start,
            end: self.end,
        }
    }

    /// Where the text of the note is, among some of the lines.
    fn places(&self, source: &Source, within: Lines) -> Vec<Lines> {
        let length = self.length();
        let Some(original) = &self.original else {
            return source.places(length, within, |at| {
                source.print(at..at + 1) == self.first && source.print(at..at + length) == self.text
            });
        };
        let original: Vec<&str> = original.split('\n').collect();
        source.places(length, within, |at| {
            let lines = source.lines[at..at + length].iter();
            let mut pairs = lines.zip(&original);
            pairs.all(|(line, original)| source.text[line.clone()] == **original)
        })
    }

    /// Whether everything above these lines is as it was.
    fn has_same_start(&self, source: &Source) -> bool {
        self.start - 1 <= source.total() && source.print(0..self.start - 1) == self.before
    }

    fn has_same_end(&self, source: &Source) -> bool {
        let from = source.total().checked_sub(self.lines_after);
        from.is_some_and(|from| source.print(from..source.total()) == self.after)
    }

    /// The one of several places with the text that is certainly the old one, as all
    /// changes are on one side of it.
    fn fixed(&self, source: &Source, places: &[Lines]) -> Option<Lines> {
        let first = places.iter().find(|lines| lines.start == self.start);
        if let Some(lines) = first.filter(|_| self.has_same_start(source)) {
            return Some(*lines);
        }
        // More text at the end of the file could end just like the old one.
        let is_like_before = places.len() == self.copies;
        let last = places
            .iter()
            .find(|lines| source.total() - lines.end == self.lines_after);
        let last = last.filter(|_| is_like_before && self.has_same_end(source));
        last.copied()
    }

    /// What stands between all that is as it was.
    fn between(&self, source: &Source) -> Option<Lines> {
        let end = source.total().checked_sub(self.lines_after)?;
        let is_some = self.start <= end;
        (is_some && self.has_same_start(source) && self.has_same_end(source)).then_some(Lines {
            start: self.start,
            end,
        })
    }

    fn found(&self, lines: Lines) -> Found {
        Found {
            state: match lines == self.lines() {
                true => State::Same,
                false => State::Moved,
            },
            now: Some(lines),
            reason: None,
        }
    }

    /// Several places could be meant.
    fn unclear(&self, count: usize) -> Found {
        let reason = match count {
            0 | 1 => "the same text was in several places, not all of which are left".to_owned(),
            count => format!("the same text is in {count} places"),
        };
        Found::changed(None, Some(reason))
    }

    pub fn find(&self, source: &Source) -> Found {
        if self.file == source.print {
            return self.found(self.lines());
        }
        match (self.target, &self.symbol) {
            (Target::Symbol, Some(symbol)) => self.find_symbol(source, symbol),
            _ => self.find_lines(source),
        }
    }

    fn find_symbol(&self, source: &Source, symbol: &Named) -> Found {
        let Named { kind, name } = symbol;
        let named = match source.named(name) {
            Ok(named) => named,
            Err(error) => return Found::changed(None, Some(error.message)),
        };
        if named.is_empty() {
            return Found::missing(format!("no {kind} '{name}' in it"));
        }
        let prints = named.iter().map(|(_, lines)| source.print_of(*lines));
        let prints: Vec<Print> = prints.collect();
        let all = || named.iter().zip(&prints);
        let equal = all().filter(|(_, print)| **print == self.text);
        let mut equal: Vec<Lines> = equal.map(|((_, lines), _)| *lines).collect();
        equal.dedup();
        match equal[..] {
            [] => {}
            [one] if self.copies == 1 => return self.found(one),
            _ => {
                return match self.fixed(source, &equal) {
                    Some(lines) => self.found(lines),
                    None => self.unclear(equal.len()),
                };
            }
        }
        // Those that were beside it, and are as they were, are not what it has become.
        let new = all().filter(|(_, print)| !self.others.contains(print));
        let new: Vec<&(Kind, Lines)> = new.map(|(one, _)| one).collect();
        let of_kind = new.iter().filter(|(other, _)| other.name() == kind);
        let of_kind: Vec<Lines> = of_kind.map(|(_, lines)| *lines).collect();
        let left = match of_kind.is_empty() {
            true => new.iter().map(|(_, lines)| *lines).collect(),
            false => of_kind,
        };
        match left[..] {
            [] => Found::missing(format!("this '{name}' is gone; others have the name")),
            [one] => Found::changed(Some(one), None),
            _ => {
                let fixed = self.between(source);
                let fixed = fixed.filter(|lines| left.contains(lines));
                let count = plural(left.len(), "symbol");
                let reason = format!("'{name}' is the name of {count} that are new or changed");
                Found::changed(fixed, fixed.is_none().then_some(reason))
            }
        }
    }

    fn find_lines(&self, source: &Source) -> Found {
        let everywhere = self.places(source, source.all());
        if let Some(lines) = self.fixed(source, &everywhere) {
            return self.found(lines);
        }
        let mut is_symbol_gone = false;
        if let (Some(within), Some(symbol)) = (&self.within, &self.symbol) {
            let named = source.named(&symbol.name).unwrap_or_default();
            is_symbol_gone = named.is_empty();
            if let Some(around) = only(&named, &symbol.kind) {
                if source.print_of(around) == within.text {
                    let start = around.start + within.offset;
                    let end = start + self.length() - 1;
                    return self.found(Lines { start, end });
                }
                let inside = everywhere
                    .iter()
                    .filter(|one| around.start <= one.start && one.end <= around.end);
                let inside: Vec<&Lines> = inside.collect();
                match inside[..] {
                    [] => {}
                    [one] if within.copies == 1 => return self.found(*one),
                    _ => return self.unclear(inside.len()),
                }
            }
        }
        match everywhere[..] {
            [] => {}
            [one] if self.copies == 1 => return self.found(one),
            _ => return self.unclear(everywhere.len()),
        }
        if let Some(lines) = self.between(source) {
            return Found::changed(Some(lines), None);
        }
        match (&self.symbol, is_symbol_gone) {
            (Some(Named { kind, name }), true) => {
                Found::missing(format!("no {kind} '{name}' in it, and none of the lines"))
            }
            _ => {
                let reason = "the lines are not there any more as they were";
                Found::changed(None, Some(reason.to_owned()))
            }
        }
    }
}
