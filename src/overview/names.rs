//! Chooses the names that stand for a file in the overview of a directory.
//!
//! Types and functions of the file come first, the longer ones before the
//! shorter ones, then the methods of types. Constants are only shown if there
//! is nothing else. The names that are
//! shown keep the order of the file, with methods in braces behind their type:
//! `Reader{open, close}, parse`.

use std::collections::{HashMap, HashSet};

use crate::budget::elide_middle;
use crate::language::Language;
use crate::syntax::{Kind, Symbol};

/// Longer names are shortened.
const MAX_NAME: usize = 60;

/// Ranks of names in a file. Lower ones are shown first.
const CODE: u8 = 0;
const CONSTANT: u8 = 1;
/// The name of the file tells it already.
const LIKE_FILE: u8 = 2;
/// A test among other code.
const TEST: u8 = 3;
/// Added to the rank of a member.
const MEMBER: u8 = 4;

/// What a file defines, each with its members.
#[derive(Debug, Default)]
pub struct Names {
    all: Vec<Name>,
    /// Indexes into `all`, the most telling first.
    by_rank: Vec<usize>,
}

#[derive(Debug)]
struct Name {
    text: String,
    chars: usize,
    /// Index of the type that a method belongs to.
    owner: Option<usize>,
    /// Of the same rank, the one with more lines is shown first.
    rank: u8,
    lines: usize,
}

/// Some of the names of a file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Shown {
    /// So many, taken by rank.
    pub count: usize,
    /// Characters that they take, with what stands between them.
    pub chars: usize,
}

impl Names {
    /// `stem` is the name of the file without its extension.
    pub fn new(symbols: &[Symbol], language: Language, stem: &str) -> Self {
        let mut names = Self::default();
        let mut known: HashMap<(Option<usize>, String), usize> = HashMap::new();
        // Namespaces and the like, which only wrap what the file defines.
        let mut wrappers: HashSet<&str> = HashSet::new();
        // The title of a document says less than the headings below it.
        let mut top = symbols.iter().filter(|symbol| symbol.depth == 0);
        let is_titled = top.next().is_some() && top.next().is_none();
        // Local functions and types are inside of these lines.
        let mut code_end = 0;
        for (index, symbol) in symbols.iter().enumerate() {
            let is_local = symbol.start <= code_end && symbol.depth > 0;
            if symbol.kind == Kind::Block || is_local {
                continue;
            }
            // `impl Display for Reader` holds what every such type has.
            let is_trait_impl = symbol.kind == Kind::Impl && symbol.name.contains(' ');
            if symbol.kind.is_code() || is_trait_impl || is_test_module(symbol, language) {
                code_end = code_end.max(symbol.end);
            }
            let holds_next = symbols
                .get(index + 1)
                .is_some_and(|next| next.depth > symbol.depth);
            let is_wrapper = match symbol.kind {
                Kind::Namespace => true,
                Kind::Module => language == Language::Ruby && holds_next,
                Kind::Section => is_titled && symbol.depth == 0 && holds_next,
                _ => false,
            };
            if is_wrapper {
                wrappers.insert(symbol.name.as_str());
                continue;
            }
            // Its file is listed as well.
            let is_declared_module =
                symbol.kind == Kind::Module && language == Language::Rust && !holds_next;
            if is_declared_module || is_trait_impl || is_test_module(symbol, language) {
                continue;
            }
            let own = without_wrapper(&symbol.name, &wrappers);
            let (owner, member) = match own.split_once("::") {
                Some((owner, member)) => (owner, Some(member)),
                None => (own, None),
            };
            let mut add = |text: &str, owner: Option<usize>, rank: u8, lines: usize| {
                let index = *known
                    .entry((owner, text.to_owned()))
                    .or_insert_with(|| names.add(text, owner, rank));
                let name = &mut names.all[index];
                name.rank = name.rank.min(rank);
                name.lines += lines;
                index
            };
            let lines = symbol.end - symbol.start + 1;
            let rank = match symbol.kind {
                kind if kind.is_value() || kind == Kind::Macro => CONSTANT,
                Kind::Function if is_test_name(own) => TEST,
                _ => CODE,
            };
            match member {
                None if owner == stem => add(owner, None, LIKE_FILE, lines),
                None => add(owner, None, rank, lines),
                // Too deep to tell much.
                Some(member) if member.contains("::") => continue,
                Some(member) => {
                    let owner_rank = if owner == stem { LIKE_FILE } else { CODE };
                    // Its lines count unless the type is around it.
                    let outside = if symbol.depth == 0 { lines } else { 0 };
                    let owner_index = add(owner, None, owner_rank, outside);
                    let is_plain = matches!(symbol.kind, Kind::Constructor | Kind::Destructor);
                    if is_plain {
                        continue;
                    }
                    add(member, Some(owner_index), MEMBER + rank, lines)
                }
            };
        }
        names.drop_constants();
        let mut by_rank: Vec<usize> = (0..names.all.len()).collect();
        by_rank.sort_by_key(|index| {
            let name = &names.all[*index];
            (name.rank, std::cmp::Reverse(name.lines), *index)
        });
        names.by_rank = by_rank;
        names
    }

    /// Constants say little next to types and functions.
    fn drop_constants(&mut self) {
        let is_constant = |name: &Name| name.rank % MEMBER == CONSTANT;
        if self.all.iter().all(is_constant) {
            return;
        }
        let mut position = vec![None; self.all.len()];
        let mut kept: Vec<Name> = Vec::new();
        for (index, mut name) in std::mem::take(&mut self.all).into_iter().enumerate() {
            name.owner = name.owner.and_then(|owner: usize| position[owner]);
            if !is_constant(&name) {
                position[index] = Some(kept.len());
                kept.push(name);
            }
        }
        self.all = kept;
    }

    fn add(&mut self, text: &str, owner: Option<usize>, rank: u8) -> usize {
        let text = elide_middle(text, MAX_NAME).into_owned();
        self.all.push(Name {
            chars: text.chars().count(),
            text,
            owner,
            rank,
            lines: 0,
        });
        self.all.len() - 1
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// As many of the names as fit into so many characters.
    pub fn fitting(&self, room: usize) -> Shown {
        const BETWEEN: usize = ", ".len();
        let mut shown = Shown::default();
        for index in &self.by_rank {
            let name = &self.all[*index];
            // The first member of a type takes braces instead of a comma.
            let extra = if shown.count == 0 { 0 } else { BETWEEN };
            let chars = shown.chars + name.chars + extra;
            let left = self.all.len() - shown.count - 1;
            if chars + rest_mark(left).len() > room {
                break;
            }
            shown.chars = chars;
            shown.count += 1;
        }
        if shown.count == 0 {
            return Shown::default();
        }
        shown.chars += rest_mark(self.all.len() - shown.count).len();
        shown
    }

    pub fn left_out(&self, shown: Shown) -> usize {
        self.all.len() - shown.count
    }

    /// The names in the order of the file, each with its members.
    pub fn list(&self, shown: Shown) -> Vec<(&str, Vec<&str>)> {
        let mut is_shown = vec![false; self.all.len()];
        for index in &self.by_rank[..shown.count] {
            is_shown[*index] = true;
        }
        let mut position = vec![0; self.all.len()];
        let mut list: Vec<(&str, Vec<&str>)> = Vec::new();
        for (index, name) in self.all.iter().enumerate() {
            match name.owner {
                _ if !is_shown[index] => {}
                Some(owner) => list[position[owner]].1.push(&name.text),
                None => {
                    position[index] = list.len();
                    list.push((&name.text, Vec::new()));
                }
            }
        }
        list
    }

    pub fn to_text(&self, shown: Shown) -> String {
        let names = self.list(shown).into_iter().map(|(name, members)| {
            if members.is_empty() {
                name.to_owned()
            } else {
                format!("{name}{{{}}}", members.join(", "))
            }
        });
        let names: Vec<String> = names.collect();
        names.join(", ") + &rest_mark(self.left_out(shown))
    }
}

/// Stands behind names that are not all.
fn rest_mark(left: usize) -> String {
    match left {
        0 => String::new(),
        left => format!(", +{left}"),
    }
}

/// The name inside of the innermost wrapper.
fn without_wrapper<'a>(name: &'a str, wrappers: &HashSet<&str>) -> &'a str {
    let mut parts = name.rmatch_indices("::");
    let outer = parts.find(|(at, _)| wrappers.contains(&name[..*at]));
    outer.map_or(name, |(at, separator)| &name[at + separator.len()..])
}

fn is_test_module(symbol: &Symbol, language: Language) -> bool {
    language == Language::Rust
        && symbol.kind == Kind::Module
        && matches!(symbol.name.as_str(), "test" | "tests")
}

/// As in `test_open`, `TestOpen` or `Test_open`.
fn is_test_name(name: &str) -> bool {
    let rest = name.strip_prefix("test").or(name.strip_prefix("Test"));
    rest.is_some_and(|rest| rest.starts_with(|c: char| c == '_' || c.is_uppercase()))
}
