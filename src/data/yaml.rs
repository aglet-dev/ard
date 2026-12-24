//! YAML by its indentation, line by line.
//!
//! A real parser gives up at the first line of a template, as Helm and Ansible
//! put into such files. Indentation is enough to find the keys.

use std::ops::Range;

use super::flow::{self, Dialect, line_end};
use super::{Builder, Shape, Tree};

/// A map or a list whose lines start at this column.
struct Level {
    column: usize,
    is_list: bool,
    /// How many nodes are open while one of its own nodes is not.
    depth: usize,
}

struct Scanner<'a> {
    text: &'a str,
    bytes: &'a [u8],
    builder: Builder,
    levels: Vec<Level>,
    /// Where the last content ended.
    end: usize,
}

pub(super) fn parse(text: &str) -> Tree {
    let mut scanner = Scanner {
        text,
        bytes: text.as_bytes(),
        builder: Builder::default(),
        levels: Vec::new(),
        end: 0,
    };
    let mut at = if text.starts_with('\u{FEFF}') { 3 } else { 0 };
    let mut is_open = false;
    while at < text.len() {
        let end = line_end(scanner.bytes, at);
        let line = text[at..end].trim_end();
        let content = line.trim_start();
        let is_mark = |mark: &str| {
            let rest = line.strip_prefix(mark);
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']))
        };
        if is_mark("---") || is_mark("...") {
            scanner.close_document();
            is_open = false;
            let rest = line[3..].trim_start();
            if !rest.is_empty() && !rest.starts_with('#') && line.starts_with('-') {
                is_open = true;
                let start = at + line.len() - rest.len();
                scanner.builder.open(at..at, at, start, Shape::Value);
                at = scanner.value(start, 0).max(end) + 1;
                continue;
            }
            at = end + 1;
            continue;
        }
        let is_directive = !is_open && line.starts_with('%');
        if content.is_empty() || content.starts_with('#') || is_directive || is_template(content) {
            at = end + 1;
            continue;
        }
        let column = line.len() - content.len();
        if !is_open {
            scanner
                .builder
                .open(at..at, at + column, at + column, Shape::Value);
            is_open = true;
        }
        at = scanner.line(at + column, column) + 1;
    }
    scanner.close_document();
    scanner.builder.finish(text.len())
}

/// Lines that only steer a template, such as `{{- if .Values.x }}` and `{% for %}`.
fn is_template(content: &str) -> bool {
    let is_whole = |start: &str, end: &str| {
        content.starts_with(start) && {
            let after = content.rfind(end).map(|at| content[at + 2..].trim());
            after.is_none_or(|after| after.is_empty() || after.starts_with('#'))
        }
    };
    is_whole("{{", "}}") || is_whole("{%", "%}")
}

impl Scanner<'_> {
    fn close_document(&mut self) {
        self.levels.clear();
        self.builder.close_to(0, self.end);
    }

    /// Reads what starts at `at`, in this column of its line. Returns the end of
    /// the last line that belongs to it.
    fn line(&mut self, mut at: usize, mut column: usize) -> usize {
        let starts_item = is_item(self.bytes, at);
        // Ends what is indented more. A list can be in the column of its key.
        while let Some(level) = self.levels.last() {
            let is_over =
                level.column > column || (level.column == column && level.is_list && !starts_item);
            if !is_over {
                break;
            }
            self.levels.pop();
        }
        let depth = self.levels.last().map_or(1, |level| {
            if level.column < column || (starts_item && !level.is_list) {
                // It is in the last node of that level.
                level.depth + 1
            } else {
                level.depth
            }
        });
        self.builder.close_to(depth, self.end);
        // Text over several lines is indented at least this much.
        let around = self.levels.last();
        let mut min_indent = around.map_or(0, |level| level.column + 1);
        // Found once: a line can hold any number of marks.
        let line = line_end(self.bytes, at);
        loop {
            let rest = &self.text[at..line];
            if is_item(self.bytes, at) {
                self.enter(at, column, true);
                self.builder.open(at..at, at, at + 1, Shape::Value);
                self.end = at + 1;
                let after = rest[1..].trim_start_matches([' ', '\t']);
                let skipped = rest.len() - after.len();
                if after.trim_end().is_empty() || after.starts_with('#') {
                    return line;
                }
                min_indent = column + 1;
                at += skipped;
                column += skipped;
                self.set_value(at);
                continue;
            }
            let Some((key, value)) = key(self.text, at) else {
                if self
                    .levels
                    .last()
                    .is_some_and(|level| level.column == column)
                {
                    // Neither a key nor an item, where only these can be.
                    self.builder.error(at);
                    self.end = at + rest.trim_end().len();
                    return line;
                }
                return self.value(at, min_indent);
            };
            self.enter(at, column, false);
            self.builder.open(key, at, value, Shape::Value);
            self.end = value;
            return self.value(value, column + 1);
        }
    }

    /// Makes the innermost node a map or a list, unless it is one already.
    fn enter(&mut self, at: usize, column: usize, is_list: bool) {
        let is_there = self
            .levels
            .last()
            .is_some_and(|level| level.column == column && level.is_list == is_list);
        if is_there {
            return;
        }
        let shape = if is_list { Shape::List } else { Shape::Map };
        if let Some(node) = self.builder.innermost() {
            if node.count > 0 || node.shape != Shape::Value {
                // The indentation does not fit what came before.
                self.builder.error(at);
            }
            if let Some(node) = self.builder.innermost() {
                node.shape = shape;
            }
        }
        self.levels.push(Level {
            column,
            is_list,
            depth: self.builder.open.len(),
        });
    }

    fn set_value(&mut self, at: usize) {
        if let Some(node) = self.builder.innermost() {
            node.value = at;
        }
    }

    /// Reads the value of the innermost node. Lines from `column` on go on with
    /// it, if it is one that can have several. Returns where the last one ends.
    fn value(&mut self, at: usize, column: usize) -> usize {
        let mut at = self.skip_properties(at);
        let line = line_end(self.bytes, at);
        let rest = self.text[at..line].trim_end();
        if rest.is_empty() || rest.starts_with('#') {
            // What is in it comes in the next lines.
            return line;
        }
        self.set_value(at);
        match rest.as_bytes()[0] {
            b'|' | b'>' if rest[1..].bytes().all(is_block_header) || rest.contains(" #") => {
                self.end = at + rest.len();
                self.continue_lines(line, column, true)
            }
            b'[' | b'{' if !rest.starts_with("{{") && !rest.starts_with("{%") => {
                self.end = flow::value(self.text, at, Dialect::Yaml, &mut self.builder);
                line_end(self.bytes, self.end)
            }
            b'"' | b'\'' => {
                self.end = flow::string(self.bytes, at, Dialect::Yaml);
                line_end(self.bytes, self.end.min(self.bytes.len()))
            }
            _ => {
                at += rest.find(" #").unwrap_or(rest.len());
                self.end = at;
                self.continue_lines(line, column, false)
            }
        }
    }

    /// Passes over `&anchor` and `!tag`.
    fn skip_properties(&self, mut at: usize) -> usize {
        loop {
            let rest = &self.text[at..line_end(self.bytes, at)];
            if !rest.starts_with(['&', '!']) {
                return at;
            }
            let end = rest.find([' ', '\t']).unwrap_or(rest.len());
            let after = &rest[end..];
            at += end + (after.len() - after.trim_start().len());
        }
    }

    /// The lines below that are indented at least this much. `is_block` is for
    /// text after `|`, in which `#` does not start a comment.
    fn continue_lines(&mut self, mut line: usize, column: usize, is_block: bool) -> usize {
        let mut last = line;
        while line < self.bytes.len() {
            let start = line + 1;
            let end = line_end(self.bytes, start.min(self.bytes.len()));
            let text = &self.text[start.min(end)..end];
            let content = text.trim();
            if !content.is_empty() {
                let indent = text.len() - text.trim_start().len();
                let is_comment = !is_block && content.starts_with('#');
                // At the top, text can start in the first column.
                let is_mark = column == 0 && matches!(content.get(..3), Some("---" | "..."));
                if indent < column || is_comment || is_mark {
                    break;
                }
                last = end;
                self.end = start + text.trim_end().len();
            }
            line = end;
        }
        last
    }
}

fn is_item(bytes: &[u8], at: usize) -> bool {
    let next = bytes.get(at + 1);
    bytes[at] == b'-' && next.is_none_or(|next| b" \t\r\n".contains(next))
}

fn is_block_header(byte: u8) -> bool {
    matches!(byte, b'+' | b'-' | b'0'..=b'9')
}

/// The key that a line starts with, and where its value starts.
fn key(text: &str, at: usize) -> Option<(Range<usize>, usize)> {
    let bytes = text.as_bytes();
    let line = line_end(bytes, at);
    let is_end = |colon: usize| {
        bytes[colon] == b':'
            && bytes
                .get(colon + 1)
                .is_none_or(|next| b" \t\r\n".contains(next))
    };
    let mut colon = at;
    if text[at..].starts_with("? ") {
        return None;
    }
    let end = if matches!(bytes[at], b'"' | b'\'') {
        colon = flow::string(bytes, at, Dialect::Yaml);
        let end = colon;
        while colon < line && matches!(bytes[colon], b' ' | b'\t') {
            colon += 1;
        }
        if colon >= line || !is_end(colon) {
            return None;
        }
        end
    } else {
        if matches!(bytes[at], b'[' | b'|' | b'>' | b'#')
            || (bytes[at] == b'{' && !text[at..].starts_with("{{"))
        {
            return None;
        }
        loop {
            if colon >= line {
                return None;
            }
            if bytes[colon..line].starts_with(b"{{") {
                // A colon in a template does not end the key.
                colon += text[colon..line].find("}}")? + 2;
                continue;
            }
            if is_end(colon) {
                break;
            }
            if bytes[colon] == b'#' && colon > at && matches!(bytes[colon - 1], b' ' | b'\t') {
                return None;
            }
            colon += 1;
        }
        at + text[at..colon].trim_end().len()
    };
    let mut value = colon + 1;
    while value < line && matches!(bytes[value], b' ' | b'\t') {
        value += 1;
    }
    Some((at..end, value))
}
