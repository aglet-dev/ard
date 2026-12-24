//! Which functions and types a patch touches.
//!
//! An added line belongs to a symbol of the new file, a removed one to a symbol
//! of the old file, so both versions are parsed.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::Serialize;

use super::patch::{FilePatch, Op, Row};
use crate::errors::Lines;
use crate::language::Language;
use crate::syntax::{self, Kind, Symbol};

/// What happened to a symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Fate {
    Added,
    Changed,
    Removed,
}

/// A symbol with changed lines in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Touched {
    pub change: Fate,
    pub kind: Kind,
    pub name: String,
    /// Changed lines that are in no smaller symbol, unless the whole symbol is
    /// new or gone.
    pub added: usize,
    pub removed: usize,
    /// Where it is in the old file. `None` if it is not there.
    pub old: Option<Lines>,
    pub new: Option<Lines>,
}

/// The symbols of one version of a file.
#[derive(Debug, Default)]
struct Version {
    symbols: Vec<Symbol>,
    names: HashSet<String>,
    parents: Vec<Option<usize>>,
    /// The innermost symbol at each line; line 1 comes first.
    by_line: Vec<Option<usize>>,
    is_partial: bool,
}

impl Version {
    fn parse(path: &Path, text: &str) -> Option<Self> {
        let parsed = syntax::parse_text(path, text).ok()?;
        let is_partial = parsed.has_errors();
        let symbols = parsed.symbols;
        let last = symbols.iter().map(|symbol| symbol.end).max();
        let mut by_line = vec![None; last.unwrap_or_default()];
        let mut around: Vec<usize> = Vec::new();
        let mut parents = Vec::new();
        for (index, symbol) in symbols.iter().enumerate() {
            around.truncate(symbol.depth);
            parents.push(around.last().copied());
            around.push(index);
            // What is inside comes later, and takes its lines.
            by_line[symbol.start - 1..symbol.end].fill(Some(index));
        }
        Some(Self {
            names: symbols.iter().map(|symbol| symbol.name.clone()).collect(),
            symbols,
            parents,
            by_line,
            is_partial,
        })
    }

    fn at(&self, line: usize) -> Option<usize> {
        *self.by_line.get(line.checked_sub(1)?)?
    }
}

/// The symbols of both versions of a file.
#[derive(Debug)]
pub struct Outlines {
    old: Version,
    new: Version,
}

impl Outlines {
    /// `None` if the language is not supported or a version is too large. The
    /// patch has to hold the whole file.
    pub fn of(patch: &FilePatch) -> Option<Self> {
        Some(Self {
            old: Version::parse(&patch.old_path, &patch.old.text)?,
            new: Version::parse(&patch.path, &patch.new.text)?,
        })
    }

    pub fn is_partial(&self) -> bool {
        self.old.is_partial || self.new.is_partial
    }

    fn version(&self, op: Op) -> &Version {
        match op {
            Op::Removed => &self.old,
            Op::Context | Op::Added => &self.new,
        }
    }

    /// The symbol a line belongs to. Inside something new or gone, that is the
    /// outermost such symbol: the methods of a new class go without saying.
    pub fn owner(&self, row: &Row) -> Option<&Symbol> {
        let (version, other, line) = match row.op {
            Op::Removed => (&self.old, &self.new, row.old),
            Op::Context | Op::Added => (&self.new, &self.old, row.new),
        };
        let mut innermost = version.at(line)?;
        while is_part(&version.symbols[innermost]) {
            innermost = version.parents[innermost]?;
        }
        let mut owner = innermost;
        let mut next = Some(innermost);
        while let Some(index) = next {
            let symbol = &version.symbols[index];
            // A section can be put below a new heading and stay as it is.
            if symbol.kind == Kind::Section && other.names.contains(&symbol.name) {
                break;
            }
            if !is_part(symbol) && !other.names.contains(&symbol.name) {
                owner = index;
            }
            next = version.parents[index].filter(|parent| {
                // The title of a document is not in the names of its sections.
                // It stands for them only if the whole document is new.
                let parent = &version.symbols[*parent].name;
                symbol.kind != Kind::Section
                    || other.names.is_empty()
                    || symbol.name.starts_with(&format!("{parent}::"))
            });
        }
        Some(&version.symbols[owner])
    }

    fn fate(&self, name: &str) -> Fate {
        match (self.old.names.contains(name), self.new.names.contains(name)) {
            (false, _) => Fate::Added,
            (_, false) => Fate::Removed,
            _ => Fate::Changed,
        }
    }

    /// Symbols with a changed line, in the order of the patch, and the number
    /// of added and removed lines outside of all symbols. Blank lines do not
    /// count: one between two functions is a change to neither.
    pub fn touched(&self, patch: &FilePatch) -> (Vec<Touched>, (usize, usize)) {
        let mut touched: Vec<Touched> = Vec::new();
        let mut by_name: HashMap<&str, usize> = HashMap::new();
        let mut outside = (0, 0);
        for row in patch.rows.iter().filter(|row| row.op != Op::Context) {
            if patch.raw_line(row).trim().is_empty() {
                continue;
            }
            let Some(symbol) = self.owner(row) else {
                match row.op {
                    Op::Removed => outside.1 += 1,
                    _ => outside.0 += 1,
                }
                continue;
            };
            let index = *by_name.entry(&symbol.name).or_insert_with(|| {
                let lines = |version: &Version| {
                    // The symbol itself, or else the first one of that name.
                    let mut same = version.symbols.iter().filter(|s| s.name == symbol.name);
                    let itself = same.clone().find(|same| std::ptr::eq(*same, symbol));
                    itself.or_else(|| same.next()).map(|symbol| Lines {
                        start: symbol.start,
                        end: symbol.end,
                    })
                };
                touched.push(Touched {
                    change: self.fate(&symbol.name),
                    kind: symbol.kind,
                    name: symbol.name.clone(),
                    added: 0,
                    removed: 0,
                    old: lines(&self.old),
                    new: lines(&self.new),
                });
                touched.len() - 1
            });
            match row.op {
                Op::Removed => touched[index].removed += 1,
                _ => touched[index].added += 1,
            }
        }
        (touched, outside)
    }

    /// All symbols of either version that pass, with the version they are in.
    fn all(&self) -> impl Iterator<Item = (Op, &Symbol)> {
        let of = |op: Op| self.version(op).symbols.iter().map(move |s| (op, s));
        of(Op::Removed).chain(of(Op::Added))
    }

    /// The names, without repetition, of the symbols that pass.
    pub fn names(&self, passes: impl Fn(&Symbol) -> bool) -> Vec<&str> {
        let mut seen = HashSet::new();
        self.all()
            .filter(|(_, symbol)| passes(symbol) && seen.insert(symbol.name.as_str()))
            .map(|(_, symbol)| symbol.name.as_str())
            .collect()
    }

    /// Whether a line is inside a symbol of that name.
    pub fn holds(&self, name: &str, row: &Row) -> bool {
        let inside = |version: &Version, line: usize| {
            let mut next = version.at(line);
            while let Some(index) = next {
                if version.symbols[index].name == name {
                    return true;
                }
                next = version.parents[index];
            }
            false
        };
        match row.op {
            Op::Removed => inside(&self.old, row.old),
            Op::Added => inside(&self.new, row.new),
            Op::Context => inside(&self.new, row.new) || inside(&self.old, row.old),
        }
    }

    /// What is known of the symbol `name`, with all changed lines in it.
    pub fn summary(&self, name: &str, patch: &FilePatch) -> Option<Touched> {
        let kind = self.all().find(|(_, symbol)| symbol.name == name)?.1.kind;
        let lines = |version: &Version| {
            let mut same = version.symbols.iter().filter(|s| s.name == name);
            same.next().map(|symbol| Lines {
                start: symbol.start,
                end: symbol.end,
            })
        };
        let count = |op| {
            let rows = patch.rows.iter().filter(|row| row.op == op);
            rows.filter(|row| self.holds(name, row)).count()
        };
        Some(Touched {
            change: self.fate(name),
            kind,
            name: name.to_owned(),
            added: count(Op::Added),
            removed: count(Op::Removed),
            old: lines(&self.old),
            new: lines(&self.new),
        })
    }

    /// Whether every symbol `inner` is inside of one called `outer`.
    pub fn is_inside(&self, inner: &str, outer: &str) -> bool {
        [&self.old, &self.new].iter().all(|version| {
            let mut named =
                (0..version.symbols.len()).filter(|index| version.symbols[*index].name == inner);
            named.all(|index| {
                let mut next = version.parents[index];
                while let Some(parent) = next {
                    if version.symbols[parent].name == outer {
                        return true;
                    }
                    next = version.parents[parent];
                }
                false
            })
        })
    }
}

/// A piece of a long function. It is found by name, but the function is what
/// counts as changed.
pub fn is_part(symbol: &Symbol) -> bool {
    symbol.kind == Kind::Block
}

/// Whether the symbols of a file at this path can be told.
pub fn is_source(path: &Path) -> bool {
    Language::with_symbols(path).is_ok()
}
