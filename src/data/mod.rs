//! The structure of files that hold data: JSON, YAML and TOML.
//!
//! All three are read into the same tree of keys and items. The scanners know
//! just enough of each format to find where every part starts and ends. They
//! never fail: what they do not understand is skipped and reported, as files
//! with templates, comments or a missing bracket still have a structure.

mod flow;
mod json;
mod parts;
mod toml;
mod yaml;

use std::ops::Range;

use crate::language::Language;
pub use parts::Parts;

/// The tree of a file. Nodes are in the order of the file, so that everything
/// in a node comes right after it.
#[derive(Debug, Default)]
pub struct Tree {
    pub nodes: Vec<Node>,
    /// Bytes at which something could not be understood.
    pub errors: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// The key as written, with its quotes. Empty for the items of a list.
    pub key: Range<usize>,
    pub shape: Shape,
    /// From the key, or the mark of an item, to the end of the value.
    pub range: Range<usize>,
    /// Where the value starts.
    pub value: usize,
    pub parent: Option<usize>,
    /// How many nodes are directly in it.
    pub count: usize,
    /// The node after this one and all that is in it.
    pub next: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Map,
    List,
    /// Anything without parts, also if it runs over several lines.
    Value,
}

pub fn parse(text: &str, language: Language) -> Tree {
    match language {
        Language::Yaml => yaml::parse(text),
        Language::Toml => toml::parse(text),
        _ => json::parse(text),
    }
}

/// Puts a tree together from start to end.
#[derive(Debug, Default)]
struct Builder {
    tree: Tree,
    /// The nodes that are not at their end yet, from the outside in.
    open: Vec<usize>,
}

impl Builder {
    /// Starts a node in the innermost one that is open. Its end is only known
    /// when it is closed.
    fn open(&mut self, key: Range<usize>, start: usize, value: usize, shape: Shape) -> usize {
        let index = self.tree.nodes.len();
        let parent = self.open.last().copied();
        if let Some(parent) = parent {
            self.tree.nodes[parent].count += 1;
        }
        self.tree.nodes.push(Node {
            key,
            shape,
            range: start..value.max(start),
            value,
            parent,
            count: 0,
            next: index + 1,
        });
        self.open.push(index);
        index
    }

    /// Ends the innermost node, which reaches up to `end`.
    fn close(&mut self, end: usize) {
        if let Some(index) = self.open.pop() {
            let next = self.tree.nodes.len();
            let node = &mut self.tree.nodes[index];
            node.range.end = node.range.end.max(end);
            node.next = next;
        }
    }

    fn close_to(&mut self, depth: usize, end: usize) {
        while self.open.len() > depth {
            self.close(end);
        }
    }

    fn innermost(&mut self) -> Option<&mut Node> {
        let index = *self.open.last()?;
        Some(&mut self.tree.nodes[index])
    }

    fn error(&mut self, at: usize) {
        self.tree.errors.push(at);
    }

    fn finish(mut self, end: usize) -> Tree {
        self.close_to(0, end);
        self.tree
    }
}

impl Tree {
    /// The nodes directly in one, or those that are in none.
    pub fn children(&self, parent: Option<usize>) -> impl Iterator<Item = usize> {
        let (mut index, end) = match parent {
            Some(parent) => (parent + 1, self.nodes[parent].next),
            None => (0, self.nodes.len()),
        };
        std::iter::from_fn(move || {
            let current = index;
            (current < end).then(|| {
                index = self.nodes[current].next;
                current
            })
        })
    }
}

/// A key without its quotes and escapes.
pub fn plain_key(key: &str) -> String {
    let quoted = key.len() >= 2 && key.starts_with(['"', '\'']) && key.ends_with(&key[..1]);
    if !quoted {
        return key.to_owned();
    }
    let inside = &key[1..key.len() - 1];
    if key.starts_with('\'') {
        return inside.replace("''", "'");
    }
    serde_json::from_str(key).unwrap_or_else(|_| inside.to_owned())
}
