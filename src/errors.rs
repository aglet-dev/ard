//! Which lines a grammar could not make sense of.

use serde::Serialize;
use tree_sitter::Node;

use crate::blocks::last_row;

/// More ranges than this are only counted: C code that hides syntax in macros
/// can have thousands.
const MAX_RANGES: usize = 20;
/// In text output, which has little room in the header.
const MAX_SHOWN: usize = 5;

/// First and last line, both included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Lines {
    pub start: usize,
    pub end: usize,
}

/// The lines around which symbols can be missing.
#[derive(Debug, Clone, Default)]
pub struct Unparsed {
    pub lines: Vec<Lines>,
    /// Ranges beyond those in `lines`.
    pub more: usize,
}

impl Unparsed {
    pub fn of(root: Node, text: &str) -> Self {
        let mut found = Vec::new();
        if root.has_error() {
            collect(root, text, &mut found);
        }
        Self::among(found)
    }

    /// Joins ranges that touch, which come in any order.
    pub(crate) fn among(mut found: Vec<Lines>) -> Self {
        found.sort_by_key(|lines| (lines.start, lines.end));
        let mut merged: Vec<Lines> = Vec::new();
        for lines in found {
            match merged.last_mut() {
                Some(last) if lines.start <= last.end + 1 => last.end = last.end.max(lines.end),
                _ => merged.push(lines),
            }
        }
        let more = merged.len().saturating_sub(MAX_RANGES);
        merged.truncate(MAX_RANGES);
        Self {
            lines: merged,
            more,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// `line 7`, or `lines 7, 12-14 and 3 more`.
    pub fn describe(&self) -> String {
        let more = self.more + self.lines.len().saturating_sub(MAX_SHOWN);
        let shown = &self.lines[..self.lines.len().min(MAX_SHOWN)];
        let is_one = more == 0 && matches!(shown, [one] if one.start == one.end);
        format!(
            "line{} {}",
            if is_one { "" } else { "s" },
            list_lines(shown, more)
        )
    }

    /// For the header of an outline or a symbol. Empty if all was understood.
    pub fn header_note(&self) -> String {
        if self.is_empty() {
            String::new()
        } else {
            format!(" | partial: could not parse {}", self.describe())
        }
    }
}

/// `7, 12-14 and 3 more`.
pub(crate) fn list_lines(lines: &[Lines], more: usize) -> String {
    let range = |lines: &Lines| match lines {
        Lines { start, end } if start == end => start.to_string(),
        Lines { start, end } => format!("{start}-{end}"),
    };
    let mut text = lines.iter().map(range).collect::<Vec<_>>().join(", ");
    if more > 0 {
        text += &format!(" and {more} more");
    }
    text
}

/// An error node can hold half of the file: a class whose end was not found,
/// with all of its members. What was recognized inside of it does not count,
/// only the loose words between.
fn collect(root: Node, text: &str, found: &mut Vec<Lines>) {
    let lines_of = |node: Node| Lines {
        start: node.start_position().row + 1,
        end: last_row(node, text) + 1,
    };
    let mut cursor = root.walk();
    // A list instead of recursion: code can be nested deeper than calls can.
    let mut nodes = vec![root];
    while let Some(node) = nodes.pop() {
        let mut has_loose = false;
        let mut is_innermost = true;
        for child in node.children(&mut cursor) {
            if child.has_error() {
                nodes.push(child);
                is_innermost = false;
            } else if node.is_error() && child.child_count() == 0 && !child.is_extra() {
                found.push(lines_of(child));
                has_loose = true;
            }
        }
        // Skipped characters can leave a mark without a node of their own.
        if is_innermost && (node.child_count() == 0 || !node.is_error()) {
            found.push(lines_of(node));
        } else if node.is_error() && !has_loose {
            // Whole constructs where none belongs.
            let start = node.start_position().row + 1;
            found.push(Lines { start, end: start });
        }
    }
}
