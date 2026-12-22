//! Runs the queries in `queries/` on a syntax tree.
//!
//! They are written in the query language of Tree-sitter, which could run them
//! as well. But it first analyzes a query against the whole grammar, which
//! takes up to 80 ms and then serves one file. This runs them right away, and
//! supports what they use: nodes, `(_)`, fields, tokens, alternatives, `?`,
//! anchors and captures. The tests compare it with the original.

use std::iter::Peekable;
use std::ops::Range;
use std::str::CharIndices;

use tree_sitter::{Language, Node, Tree};

pub struct Query<'q> {
    patterns: Vec<Pattern<'q>>,
    /// For each kind of node, the patterns that can start there.
    starts: Vec<Vec<usize>>,
}

/// What a pattern found: captured nodes by name.
pub struct Match<'q, 't> {
    /// Index of the pattern in the file.
    pub pattern: usize,
    pub captures: Vec<(&'q str, Node<'t>)>,
}

struct Pattern<'q> {
    what: What<'q>,
    field: Option<u16>,
    is_optional: bool,
    /// After a `.`: directly after the pattern before it, or the first child.
    is_anchored: bool,
    captures: Vec<&'q str>,
}

enum What<'q> {
    Node {
        /// `None` for `(_)`, which is any named node.
        kind: Option<u16>,
        children: Vec<Pattern<'q>>,
        /// A `.` at the end: no named child follows.
        ends: bool,
    },
    OneOf(Vec<Pattern<'q>>),
}

type Children<'t> = Vec<(Node<'t>, Option<u16>)>;
type Captured<'q, 't> = Vec<(&'q str, Node<'t>)>;

impl<'q> Query<'q> {
    /// Panics if the source is invalid: the queries are part of the program.
    pub fn new(grammar: &Language, source: &'q str) -> Self {
        let mut parser = PatternParser {
            grammar,
            source,
            tokens: tokens(source).peekable(),
        };
        let mut patterns = Vec::new();
        while parser.tokens.peek().is_some() {
            patterns.push(parser.pattern());
        }
        let mut starts = vec![Vec::new(); grammar.node_kind_count()];
        for (index, pattern) in patterns.iter().enumerate() {
            let alternatives = match &pattern.what {
                What::OneOf(alternatives) => alternatives.as_slice(),
                What::Node { .. } => std::slice::from_ref(pattern),
            };
            for one in alternatives {
                let What::Node {
                    kind: Some(kind), ..
                } = one.what
                else {
                    panic!("a pattern starts with a node of a known kind");
                };
                starts[usize::from(kind)].push(index);
            }
        }
        Self { patterns, starts }
    }

    /// Calls `visit` for every match, from the start of the tree to its end.
    pub fn run<'t>(&self, tree: &'t Tree, mut visit: impl FnMut(Match<'q, 't>)) {
        let mut cursor = tree.walk();
        loop {
            let node = cursor.node();
            // Error nodes have a kind beyond those of the grammar.
            let starts = self.starts.get(usize::from(node.kind_id()));
            for &pattern in starts.into_iter().flatten() {
                for captures in self.patterns[pattern].matches(node) {
                    visit(Match { pattern, captures });
                }
            }
            if cursor.goto_first_child() {
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return;
                }
            }
        }
    }
}

impl<'q> Pattern<'q> {
    /// Every way in which the node fits, without looking at the field.
    fn matches<'t>(&self, node: Node<'t>) -> Vec<Captured<'q, 't>> {
        let mut found = match &self.what {
            What::OneOf(alternatives) => {
                alternatives.iter().flat_map(|a| a.matches(node)).collect()
            }
            What::Node {
                kind,
                children,
                ends,
            } => {
                let fits = match kind {
                    Some(kind) => *kind == node.kind_id(),
                    None => node.is_named(),
                };
                if !fits {
                    return Vec::new();
                }
                if children.is_empty() {
                    vec![Vec::new()]
                } else {
                    matches_in(children, *ends, &children_of(node), 0)
                }
            }
        };
        for captured in &mut found {
            captured.extend(self.captures.iter().map(|name| (*name, node)));
        }
        found
    }
}

fn children_of(node: Node) -> Children {
    let mut cursor = node.walk();
    let mut children = Vec::new();
    if cursor.goto_first_child() {
        loop {
            let field = cursor.field_id().map(|field| field.get());
            children.push((cursor.node(), field));
            if !cursor.goto_next_sibling() {
                break;
            }
        }
    }
    children
}

/// Every way to find `patterns` in this order among the children from `from`.
/// Children may stand between them unless an anchor forbids it.
fn matches_in<'q, 't>(
    patterns: &[Pattern<'q>],
    ends: bool,
    children: &Children<'t>,
    from: usize,
) -> Vec<Captured<'q, 't>> {
    let Some((first, others)) = patterns.split_first() else {
        let is_last = !children[from..].iter().any(|(node, _)| node.is_named());
        return if ends && !is_last {
            Vec::new()
        } else {
            vec![Vec::new()]
        };
    };
    let mut found = Vec::new();
    for (index, (child, field)) in children.iter().enumerate().skip(from) {
        if first.field.is_none() || first.field == *field {
            let heads = first.matches(*child);
            if !heads.is_empty() {
                let tails = matches_in(others, ends, children, index + 1);
                for head in &heads {
                    let whole = |tail: &Captured<'q, 't>| [&head[..], &tail[..]].concat();
                    found.extend(tails.iter().map(whole));
                }
            }
        }
        // Tokens between two nodes do not count.
        if first.is_anchored && child.is_named() {
            break;
        }
    }
    if found.is_empty() && first.is_optional {
        return matches_in(others, ends, children, from);
    }
    found
}

/// Pieces of the source: punctuation, `"tokens"`, and words such as `name:`,
/// `@name` and `identifier`.
fn tokens(source: &str) -> impl Iterator<Item = Range<usize>> {
    let mut chars = source.char_indices().peekable();
    std::iter::from_fn(move || {
        let skip_to = |chars: &mut Peekable<CharIndices>, stop: fn(char) -> bool| {
            while chars.next_if(|(_, c)| !stop(*c)).is_some() {}
            chars.peek().map_or(source.len(), |(index, _)| *index)
        };
        loop {
            let (start, c) = chars.next()?;
            let end = match c {
                c if c.is_whitespace() => continue,
                ';' => {
                    skip_to(&mut chars, |c| c == '\n');
                    continue;
                }
                '"' => {
                    skip_to(&mut chars, |c| c == '"');
                    chars.next();
                    skip_to(&mut chars, |_| true)
                }
                '(' | ')' | '[' | ']' | '.' | '?' => start + 1,
                _ => skip_to(&mut chars, |c| c.is_whitespace() || "()[]?".contains(c)),
            };
            return Some(start..end);
        }
    })
}

struct PatternParser<'q, 'g, I: Iterator> {
    grammar: &'g Language,
    source: &'q str,
    tokens: Peekable<I>,
}

impl<'q, I: Iterator<Item = Range<usize>>> PatternParser<'q, '_, I> {
    fn next(&mut self) -> &'q str {
        &self.source[self.tokens.next().expect("the query is complete")]
    }

    fn next_if(&mut self, accept: impl Fn(&str) -> bool) -> Option<&'q str> {
        let source = self.source;
        let token = self
            .tokens
            .next_if(|token| accept(&source[token.clone()]))?;
        Some(&source[token])
    }

    fn pattern(&mut self) -> Pattern<'q> {
        let field = self.next_if(|token| token.ends_with(':')).map(|name| {
            let field = self.grammar.field_id_for_name(name.trim_end_matches(':'));
            field
                .unwrap_or_else(|| panic!("unknown field {name}"))
                .get()
        });
        let what = match self.next() {
            "[" => {
                let mut alternatives = Vec::new();
                while self.next_if(|token| token == "]").is_none() {
                    alternatives.push(self.pattern());
                }
                What::OneOf(alternatives)
            }
            "(" => {
                let name = self.next();
                let mut children = Vec::new();
                let mut ends = false;
                while self.next_if(|token| token == ")").is_none() {
                    let is_anchored = self.next_if(|token| token == ".").is_some();
                    ends = is_anchored && self.next_if(|token| token == ")").is_some();
                    if ends {
                        break;
                    }
                    children.push(Pattern {
                        is_anchored,
                        ..self.pattern()
                    });
                }
                What::Node {
                    kind: (name != "_").then(|| self.kind(name, true)),
                    children,
                    ends,
                }
            }
            token => What::Node {
                kind: Some(self.kind(token.trim_matches('"'), false)),
                children: Vec::new(),
                ends: false,
            },
        };
        let is_optional = self.next_if(|token| token == "?").is_some();
        let mut captures = Vec::new();
        while let Some(name) = self.next_if(|token| token.starts_with('@')) {
            captures.push(&name[1..]);
        }
        Pattern {
            what,
            field,
            is_optional,
            is_anchored: false,
            captures,
        }
    }

    fn kind(&self, name: &str, is_named: bool) -> u16 {
        let kind = self.grammar.id_for_node_kind(name, is_named);
        assert!(kind != 0, "unknown node {name}");
        kind
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tree_sitter::StreamingIterator;

    /// Captures as text that can be compared, sorted.
    type Found = Vec<(usize, Vec<(String, Range<usize>)>)>;

    fn found_here(grammar: &Language, query: &str, tree: &Tree) -> Found {
        let mut found = Vec::new();
        Query::new(grammar, query).run(tree, |one| {
            let captures = one.captures.iter();
            let captures = captures.map(|(name, node)| (name.to_string(), node.byte_range()));
            let mut captures: Vec<_> = captures.collect();
            captures.sort_by_key(|(name, range)| (range.start, range.end, name.clone()));
            found.push((one.pattern, captures));
        });
        found.sort_by_key(|one| format!("{one:?}"));
        found
    }

    fn found_by_original(grammar: &Language, query: &str, tree: &Tree, text: &str) -> Found {
        let query = tree_sitter::Query::new(grammar, query).unwrap();
        let mut cursor = tree_sitter::QueryCursor::new();
        let mut matches = cursor.matches(&query, tree.root_node(), text.as_bytes());
        let mut found = Vec::new();
        while let Some(one) = matches.next() {
            let captures = one.captures().iter().map(|capture| {
                let name = query.capture_names()[capture.index as usize];
                (name.to_string(), capture.node.byte_range())
            });
            let mut captures: Vec<_> = captures.collect();
            captures.sort_by_key(|(name, range)| (range.start, range.end, name.clone()));
            found.push((one.pattern_index, captures));
        }
        found.sort_by_key(|one| format!("{one:?}"));
        found
    }

    #[test]
    fn matches_are_those_of_tree_sitter() {
        for language in crate::language::Language::ALL {
            let Some((grammar, query)) = language.definition() else {
                continue;
            };
            let name = language.name();
            let samples = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/samples");
            let mut compared = 0;
            for file in std::fs::read_dir(samples).unwrap() {
                let path = file.unwrap().path();
                if crate::language::Language::of(&path) != Some(language) {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                let mut parser = tree_sitter::Parser::new();
                parser.set_language(&grammar).unwrap();
                // The second one has syntax errors.
                for text in [&text[..], &text.replacen(')', "", 40)] {
                    let tree = parser.parse(text, None).unwrap();
                    let here = found_here(&grammar, query, &tree);
                    let original = found_by_original(&grammar, query, &tree, text);
                    assert_eq!(here, original, "{name}");
                    compared += here.len();
                }
            }
            assert!(compared > 100, "{name}: {compared}");
        }
    }
}
