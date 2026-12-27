//! Finds the function or type that a match is in, to show it whole.

use std::path::Path;

use serde::Serialize;

use crate::blocks::LONG;
use crate::language::Language;
use crate::syntax::{self, Kind, Symbol};

/// Lines before and after a match.
type Context = (usize, usize);

/// Lines that are shown for one or more matches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Part {
    pub start: usize,
    pub end: usize,
    /// The innermost symbol around them. It can be longer than the part.
    pub symbol: Option<Owner>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Owner {
    pub kind: Kind,
    pub name: String,
    pub start: usize,
    pub end: usize,
}

impl Part {
    /// The lines near a match.
    pub fn window(n: usize, (before, after): Context, last: usize) -> Self {
        Self {
            start: n.saturating_sub(before).max(1),
            end: n.saturating_add(after).min(last),
            symbol: None,
        }
    }

    fn holds(&self, other: &Self) -> bool {
        self.start <= other.start && other.end <= self.end
    }

    /// The symbol, if only some of its lines are shown.
    pub fn longer_symbol(&self) -> Option<&Owner> {
        let symbol = self.symbol.as_ref();
        symbol.filter(|symbol| symbol.start < self.start || self.end < symbol.end)
    }
}

/// A source file with the parts to show of it.
pub struct Source {
    pub text: String,
    pub parts: Vec<Part>,
}

impl Source {
    /// `matches` are line numbers in ascending order. Returns `None` for a file
    /// whose symbols cannot be told.
    pub fn new(path: &Path, matches: &[usize], context: Context) -> Option<Self> {
        Language::with_symbols(path).ok()?;
        let outline = syntax::parse(path).ok()?;
        let parts = matches
            .iter()
            .map(|n| part_of(&outline.symbols, *n, context, outline.total_lines));
        Some(Self {
            parts: merge(parts),
            text: outline.text,
        })
    }
}

/// What of the code around a line makes sense by itself.
#[derive(Debug, Clone, Copy)]
pub enum Around<'a> {
    /// The function or type that holds it, which is not long.
    Whole(&'a Symbol),
    /// The smallest block that does, of a symbol that is long.
    Block { block: &'a Symbol, of: &'a Symbol },
    /// No such block of this symbol is short.
    Long(&'a Symbol),
}

/// Finds the innermost function or type that holds line `n`.
pub fn around(symbols: &[Symbol], n: usize) -> Option<Around<'_>> {
    let length = |symbol: &&Symbol| symbol.end - symbol.start;
    let is_short = |symbol: &&Symbol| length(symbol) < LONG;
    let holding = symbols.iter().filter(|symbol| symbol.holds(n));
    let (blocks, mut named): (Vec<_>, Vec<_>) =
        holding.partition(|symbol| symbol.kind == Kind::Block);
    // Of equally long ones, the last is the innermost.
    named.reverse();
    named.sort_by_key(length);
    let innermost = *named.first()?;
    // A function inside of a function says little without the outer one.
    let outer = named.iter().skip(1);
    let outer = outer.take_while(|symbol| symbol.kind.is_code() && is_short(symbol));
    let shown = outer.last().copied().unwrap_or(innermost);
    if is_short(&shown) {
        return Some(Around::Whole(shown));
    }
    let block = blocks.into_iter().filter(is_short).min_by_key(length);
    Some(match block {
        Some(block) => Around::Block {
            block,
            of: innermost,
        },
        None => Around::Long(innermost),
    })
}

/// What to show for a match in line `n`: the function or type that holds it if
/// that is not long, else the smallest block of it that does, else the lines
/// next to the match. In Markdown, always the latter.
fn part_of(symbols: &[Symbol], n: usize, context: Context, last: usize) -> Part {
    let owner = |symbol: &Symbol| Owner {
        kind: symbol.kind,
        name: symbol.name.clone(),
        start: symbol.start,
        end: symbol.end,
    };
    let part = |symbol: &Symbol, owned_by: &Symbol| Part {
        start: symbol.start,
        end: symbol.end,
        symbol: Some(owner(owned_by)),
    };
    match around(symbols, n) {
        None => Part::window(n, context, last),
        // Prose is not as closely knit as code: what is near the match will do,
        // and whole sections would leave no room for the code that is looked for.
        Some(Around::Whole(symbol)) if symbol.kind != Kind::Section => part(symbol, symbol),
        Some(Around::Block { block, of }) => part(block, of),
        Some(Around::Whole(symbol) | Around::Long(symbol)) => Part {
            symbol: Some(owner(symbol)),
            ..Part::window(n, context, last)
        },
    }
}

/// Joins parts that overlap, so that each line is shown once.
pub fn merge(parts: impl Iterator<Item = Part>) -> Vec<Part> {
    let mut merged: Vec<Part> = Vec::new();
    for mut part in parts {
        while let Some(before) = merged.pop_if(|before| part.start <= before.end) {
            let symbol = if part.symbol == before.symbol || before.holds(&part) {
                before.symbol.clone()
            } else if part.holds(&before) {
                part.symbol.clone()
            } else {
                None
            };
            part = Part {
                start: part.start.min(before.start),
                end: part.end.max(before.end),
                symbol,
            };
        }
        merged.push(part);
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    fn symbol(kind: Kind, name: &str, start: usize, end: usize) -> Symbol {
        Symbol {
            kind,
            name: name.to_owned(),
            start,
            end,
            depth: 0,
            signature: String::new(),
            signature_range: 0..0,
            is_declaration: false,
        }
    }

    fn shown(symbols: &[Symbol], matches: &[usize]) -> Vec<(usize, usize, Option<String>)> {
        let parts = matches.iter().map(|n| part_of(symbols, *n, (3, 3), 1000));
        let parts = merge(parts).into_iter();
        parts
            .map(|part| {
                let longer = part.longer_symbol().map(|symbol| symbol.name.clone());
                (part.start, part.end, longer)
            })
            .collect()
    }

    #[test]
    fn a_match_brings_the_smallest_whole_that_makes_sense() {
        let symbols = [
            symbol(Kind::Struct, "Small", 5, 9),
            symbol(Kind::Class, "Big", 20, 400),
            symbol(Kind::Method, "Big::short", 30, 50),
            symbol(Kind::Function, "Big::short::inner", 35, 40),
            symbol(Kind::Method, "Big::long", 100, 300),
            symbol(Kind::Block, "Big::long::run", 150, 180),
            symbol(Kind::Block, "Big::long::run::each", 160, 175),
        ];
        let long = || Some("Big::long".to_owned());
        assert_eq!(shown(&symbols, &[1]), [(1, 4, None)]);
        assert_eq!(shown(&symbols, &[7]), [(5, 9, None)]);
        assert_eq!(shown(&symbols, &[36, 48]), [(30, 50, None)]);
        assert_eq!(shown(&symbols, &[165]), [(160, 175, long())]);
        assert_eq!(shown(&symbols, &[152]), [(150, 180, long())]);
        assert_eq!(shown(&symbols, &[165, 178]), [(150, 180, long())]);
        assert_eq!(shown(&symbols, &[200]), [(197, 203, long())]);
        assert_eq!(shown(&symbols, &[200, 205]), [(197, 208, long())]);
        assert_eq!(
            shown(&symbols, &[22, 36]),
            [(19, 25, Some("Big".to_owned())), (30, 50, None)],
            "a window can reach out of the symbol"
        );
        assert_eq!(shown(&symbols, &[999]), [(996, 1000, None)]);
    }
}
