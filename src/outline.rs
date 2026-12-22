//! Lists the symbols of a file within the budget.

use std::fmt::Write;
use std::path::Path;

use serde::Serialize;
use tree_sitter::Tree;

use crate::budget::{Budget, elide_middle};
use crate::config::{Config, Overrides};
use crate::model::{Envelope, Error, ErrorCode};
use crate::reader::{encoding_note, header_path, plural, truncation_note};
use crate::resume::{Resume, command_line, json_args};
use crate::syntax::{self, Kind, Symbol};

/// Indentation stops here; code nested deeper is not written by hand.
const MAX_INDENT: usize = 20;
/// Longer names are shortened, also in JSON.
const MAX_NAME: usize = 200;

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
    /// The file has syntax errors, so symbols may be missing.
    pub partial: bool,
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
    /// The line of text output.
    #[serde(skip)]
    line: String,
    #[serde(skip)]
    is_cut: bool,
}

#[derive(Debug)]
pub struct Listing {
    pub data: OutlineData,
    /// Symbols that did not fit come first, then those with a cut line.
    hidden: Vec<Resume>,
    /// Freeing it takes a tenth of the time of an outline, which a process
    /// that is about to end can save by forgetting the listing.
    _tree: Tree,
}

/// `skip` leaves out that many symbols from the start.
pub fn outline(path: &Path, skip: usize, config: &Config) -> Result<Listing, Error> {
    let source = syntax::parse(path)?;
    let total = source.symbols.len();
    if skip > 0 && skip >= total {
        let symbols = plural(total, "symbol");
        return Err(Error::new(
            ErrorCode::Usage,
            format!("cannot skip {skip}: '{}' has {symbols}", path.display()),
        ));
    }
    let mut budget = Budget::new(config);
    let symbols = entries(&source.symbols[skip..], &mut budget);
    let shown = skip + symbols.len();
    let not_reached = (shown < total).then_some(Resume::Symbols { skip: shown });
    let cut = symbols.iter().filter(|entry| entry.is_cut);
    let cut = cut.map(|entry| Resume::Line {
        start: entry.start,
        end: Some(entry.end),
    });
    let hidden = not_reached.into_iter().chain(cut).collect();
    Ok(Listing {
        data: OutlineData {
            path: path.to_string_lossy().into_owned(),
            language: source.language.name(),
            encoding: source.encoding.name(),
            encoding_guessed: source.encoding.is_guessed(),
            replacements: source.replacements,
            partial: source.is_partial,
            total_lines: source.total_lines,
            total_symbols: total,
            skipped_symbols: skip,
            remaining_symbols: total - shown,
            symbols,
        },
        hidden,
        _tree: source.tree,
    })
}

/// The symbols that fit. A symbol costs its line of text output, so that JSON
/// stops at the same one.
pub(crate) fn entries<'a>(
    symbols: impl IntoIterator<Item = &'a Symbol>,
    budget: &mut Budget,
) -> Vec<Entry> {
    let entry = |symbol: &Symbol| {
        let name = elide_middle(&symbol.name, MAX_NAME);
        let indent = 2 * symbol.depth.min(MAX_INDENT);
        let label = format!("{:indent$}{} {name} | ", "", symbol.kind.name());
        let prefix = format!("{:>9} | ", format!("{}-{}", symbol.start, symbol.end));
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
            line: format!("{prefix}{}", shown.to_string().trim_end()),
            is_cut: shown.truncated_chars > 0,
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
        let data = &self.data;
        let total = data.total_symbols;
        let range = match data.symbols.len() {
            0 => "no symbols".to_owned(),
            count => {
                let first = data.skipped_symbols + 1;
                format!("symbols {first}-{} of {total}", first + count - 1)
            }
        };
        let partial = if data.partial {
            "partial: syntax errors | "
        } else {
            ""
        };
        let mut out = format!(
            "{} | {} | {range} | {} | {} | {partial}{}\n",
            header_path(&data.path),
            data.language,
            plural(data.total_lines, "line"),
            encoding_note(&data.encoding, data.encoding_guessed, data.replacements),
            truncation_note(!self.hidden.is_empty()),
        );
        push_entries(&mut out, &data.symbols);
        self.push_hints(&mut out, path, limits);
        out
    }

    /// Prints how to go on and how to read the first symbol with a cut line.
    /// The others are marked in place and only counted here.
    fn push_hints(&self, out: &mut String, path: &Path, limits: &Overrides) {
        let mut cut_shown = false;
        for (index, hidden) in self.hidden.iter().enumerate() {
            if cut_shown {
                let others = plural(self.hidden.len() - index, "more line");
                let _ = writeln!(out, "cut at the same column: {others}");
                break;
            }
            let label = match hidden {
                Resume::Line { start, .. } if index > 0 => format!("rest of {start}"),
                _ => "next".to_owned(),
            };
            cut_shown = matches!(hidden, Resume::Line { .. });
            if let Some(command) = command_line(&hidden.args(path, limits)) {
                let _ = writeln!(out, "{label}: {command}");
            }
        }
    }

    pub fn to_envelope(&self, path: &Path, limits: &Overrides) -> Envelope<&OutlineData> {
        let next = self.hidden.first().map(|next| next.args(path, limits));
        let envelope = Envelope::success("outline", &self.data);
        match next {
            Some(args) => envelope.truncated(json_args(&args)),
            None => envelope,
        }
    }
}
