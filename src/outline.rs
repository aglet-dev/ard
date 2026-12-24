//! Lists the symbols of a file within the budget.

use std::fmt::Write;
use std::ops::Range;
use std::path::Path;

use serde::Serialize;
use tree_sitter::Tree;

use crate::budget::{Budget, elide_middle};
use crate::config::{Config, Overrides};
use crate::errors::{Lines, list_lines};
use crate::model::{Envelope, Error, ErrorCode};
use crate::reader::{encoding_cell, header_path, line_range, plural, truncation_note};
use crate::resume::{Resume, command_line, json_args};
use crate::syntax::{self, Kind, Symbol};

/// Indentation stops here; code nested deeper is not written by hand.
const MAX_INDENT: usize = 20;
/// Longer names are shortened, also in JSON.
const MAX_NAME: usize = 200;
/// Of the signatures that were cut, so many are located below the outline.
const MAX_CUT_SHOWN: usize = 8;

/// The `data` object of `ard outline --json`.
#[derive(Debug, Serialize)]
pub struct OutlineData {
    /// The path as given; bytes that are not Unicode are replaced.
    pub path: String,
    pub language: &'static str,
    pub encoding: String,
    pub encoding_guessed: bool,
    /// Malformed byte sequences in the file. Each is read as U+FFFD.
    pub replacements: usize,
    /// The grammar did not understand all of the file, so symbols may be missing.
    pub partial: bool,
    /// Where that is, up to 20 places.
    pub unparsed: Vec<Lines>,
    pub more_unparsed: usize,
    pub total_lines: usize,
    pub total_symbols: usize,
    /// Symbols left out before the first one here.
    pub skipped_symbols: usize,
    pub remaining_symbols: usize,
    pub symbols: Vec<Entry>,
}

/// A symbol as it is shown.
#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub kind: Kind,
    /// Qualified with `::` in every language.
    pub name: String,
    pub start: usize,
    pub end: usize,
    pub depth: usize,
    pub signature: String,
    /// Characters cut from the end of the signature.
    pub truncated_chars: usize,
    /// Where to read the whole signature, if it was cut.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature_lines: Option<Lines>,
    /// The line of text output.
    #[serde(skip)]
    line: String,
}

#[derive(Debug)]
pub struct Listing {
    pub data: OutlineData,
    note: String,
    /// The symbols that did not fit.
    rest: Option<Resume>,
    /// The first signature that was cut.
    first_cut: Option<Resume>,
    /// Freeing it takes a tenth of the time of an outline, which a process
    /// that is about to end can save by forgetting the listing.
    _tree: Tree,
}

/// `skip` leaves out that many symbols from the start.
pub fn outline(path: &Path, skip: usize, config: &Config) -> Result<Listing, Error> {
    outline_within(path, skip, &mut Budget::new(config), config)
}

/// Takes from a budget that other outlines share.
pub(crate) fn outline_within(
    path: &Path,
    skip: usize,
    budget: &mut Budget,
    config: &Config,
) -> Result<Listing, Error> {
    let source = syntax::parse(path)?;
    let total = source.symbols.len();
    if skip > 0 && skip >= total {
        let symbols = plural(total, "symbol");
        return Err(Error::new(
            ErrorCode::Usage,
            format!("cannot skip {skip}: '{}' has {symbols}", path.display()),
        ));
    }
    let symbols = entries(&source.symbols[skip..], &source.text, budget);
    let shown = skip + symbols.len();
    let first_cut = symbols.iter().zip(&source.symbols[skip..]);
    let mut first_cut = first_cut.filter_map(|(entry, symbol)| {
        let lines = entry.signature_lines?;
        let width = width_of(&source.text, &symbol.signature_range);
        Some(Resume::Signature {
            lines,
            width: (width > config.max_line_len.get()).then_some(width),
        })
    });
    let first_cut = first_cut.next();
    Ok(Listing {
        data: OutlineData {
            path: path.to_string_lossy().into_owned(),
            language: source.language.name(),
            encoding: source.encoding.name(),
            encoding_guessed: source.encoding.is_guessed(),
            replacements: source.replacements,
            partial: !source.unparsed.is_empty(),
            unparsed: source.unparsed.lines.clone(),
            more_unparsed: source.unparsed.more,
            total_lines: source.total_lines,
            total_symbols: total,
            skipped_symbols: skip,
            remaining_symbols: total - shown,
            symbols,
        },
        note: source.unparsed.header_note(),
        rest: (shown < total).then_some(Resume::Symbols { skip: shown }),
        first_cut,
        _tree: source.tree,
    })
}

/// Lines of a range of bytes.
fn lines_of(text: &str, range: &Range<usize>) -> Lines {
    let start = text[..range.start].matches('\n').count() + 1;
    let end = start + text[range.clone()].matches('\n').count();
    Lines { start, end }
}

/// How many characters of each line it takes to show all of the range.
fn width_of(text: &str, range: &Range<usize>) -> usize {
    let start = text[..range.start].rfind('\n').map_or(0, |at| at + 1);
    let lines = text[start..range.end].lines();
    let widths = lines.map(|line| line.chars().count());
    widths.max().unwrap_or_default()
}

/// The symbols that fit. A symbol costs its line of text output, so that JSON
/// stops at the same one.
pub(crate) fn entries<'a>(
    symbols: impl IntoIterator<Item = &'a Symbol>,
    text: &str,
    budget: &mut Budget,
) -> Vec<Entry> {
    let entry = |symbol: &Symbol| {
        let name = elide_middle(&symbol.name, MAX_NAME);
        let indent = 2 * symbol.depth.min(MAX_INDENT);
        let label = match symbol.kind {
            // Its line says more than its name.
            Kind::Block => format!("{:indent$}block | ", ""),
            kind => format!("{:indent$}{} {name} | ", "", kind.name()),
        };
        let prefix = format!("{}\t", line_range(symbol.start, symbol.end));
        let whole = label.clone() + &symbol.signature;
        let shown = budget.admit(prefix.len(), &whole)?;
        let signature = shown.text.get(label.len()..).unwrap_or_default();
        Some(Entry {
            kind: symbol.kind,
            name: name.into_owned(),
            start: symbol.start,
            end: symbol.end,
            depth: symbol.depth,
            signature: signature.to_owned(),
            truncated_chars: symbol.signature.chars().count() - signature.chars().count(),
            // The value of a constant is no signature, and can be a lot of data.
            signature_lines: (shown.truncated_chars > 0 && !symbol.kind.is_value())
                .then(|| lines_of(text, &symbol.signature_range)),
            line: format!("{prefix}{}", shown.to_string().trim_end()),
        })
    };
    symbols.into_iter().map_while(entry).collect()
}

/// Adds one line per symbol to text output.
pub(crate) fn push_entries(out: &mut String, entries: &[Entry]) {
    for entry in entries {
        *out += &entry.line;
        out.push('\n');
    }
}

impl Listing {
    /// Text output: header, one line per symbol, then a command for the rest.
    pub fn to_text(&self, path: &Path, limits: &Overrides) -> String {
        let mut out = self.header_and_entries();
        self.push_hints(&mut out, path, limits, true);
        out
    }

    /// One of several outlines. How to go on is left to the caller.
    pub(crate) fn section(&self, path: &Path, limits: &Overrides) -> String {
        let mut out = self.header_and_entries();
        self.push_hints(&mut out, path, limits, false);
        out
    }

    fn header_and_entries(&self) -> String {
        let data = &self.data;
        let total = data.total_symbols;
        let range = match data.symbols.len() {
            0 => "no symbols".to_owned(),
            count if count == total => plural(total, "symbol"),
            count => {
                let first = data.skipped_symbols + 1;
                format!("symbols {first}-{} of {total}", first + count - 1)
            }
        };
        let mut out = format!(
            "{} | {} | {range}{}{}{}\n",
            header_path(&data.path),
            plural(data.total_lines, "line"),
            encoding_cell(&data.encoding, data.encoding_guessed, data.replacements),
            self.note,
            self.truncation_note(),
        );
        push_entries(&mut out, &data.symbols);
        out
    }

    /// A cut signature does not make the outline incomplete.
    fn truncation_note(&self) -> String {
        let is_cut = |entry: &&Entry| entry.signature_lines.is_some();
        match self.data.symbols.iter().filter(is_cut).count() {
            count if count > 0 && self.rest.is_none() => {
                format!(" | {} cut", plural(count, "signature"))
            }
            _ => truncation_note(self.rest.is_some()).to_owned(),
        }
    }

    /// Prints how to go on and how to complete signatures. The first one gets a
    /// command, of others only the lines are given.
    fn push_hints(&self, out: &mut String, path: &Path, limits: &Overrides, says_next: bool) {
        let mut hint = |label: &str, resume: &Resume| {
            if let Some(command) = command_line(&resume.args(path, limits)) {
                let _ = writeln!(out, "{label}: {command}");
            }
        };
        if let Some(rest) = self.rest.as_ref().filter(|_| says_next) {
            hint("next", rest);
        }
        if let Some(first) = &self.first_cut {
            hint("full signature", first);
        }
        let cut = self.data.symbols.iter();
        let others: Vec<Lines> = cut
            .filter_map(|entry| entry.signature_lines)
            .skip(1)
            .collect();
        if !others.is_empty() {
            let (shown, more) = others.split_at(others.len().min(MAX_CUT_SHOWN));
            let lines = list_lines(shown, more.len());
            let _ = writeln!(out, "other cut signatures: lines {lines}");
        }
    }

    /// Where to go on if not all symbols fit.
    pub(crate) fn next_skip(&self) -> Option<usize> {
        match self.rest {
            Some(Resume::Symbols { skip }) => Some(skip),
            _ => None,
        }
    }

    pub fn to_envelope(&self, path: &Path, limits: &Overrides) -> Envelope<&OutlineData> {
        let next = self.rest.as_ref().map(|next| next.args(path, limits));
        let envelope = Envelope::success("outline", &self.data);
        match next {
            Some(args) => envelope.truncated(json_args(&args)),
            None => envelope,
        }
    }
}
