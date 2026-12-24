//! Values with brackets: all of JSON, and parts of YAML and TOML.

use std::ops::Range;

use super::{Builder, Shape};

/// What the formats write in different ways.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Dialect {
    /// Also with comments, and without quotes, as in JSON5.
    Json,
    Yaml,
    Toml,
}

/// Reads one value that starts at `at`, and all that is in it, into the
/// innermost open node. Returns where it ends.
///
/// Brackets may be nested to any depth, so they are kept in a list rather than
/// followed by recursion.
pub(super) fn value(text: &str, at: usize, dialect: Dialect, builder: &mut Builder) -> usize {
    let bytes = text.as_bytes();
    let base = builder.open.len();
    let mut at = at;
    // The key that the next value belongs to.
    let mut key: Option<Range<usize>> = None;
    // The closing brackets that are waited for. The first is that of the value.
    let mut closing: Vec<u8> = Vec::new();
    loop {
        at = skip_blank(bytes, at, dialect);
        let Some(&byte) = bytes.get(at) else {
            if !closing.is_empty() {
                builder.error(at.saturating_sub(1));
            }
            break;
        };
        match byte {
            b'{' | b'[' => {
                let shape = if byte == b'{' {
                    Shape::Map
                } else {
                    Shape::List
                };
                if closing.is_empty() {
                    // The node of the value itself is there already.
                    if let Some(node) = builder.innermost() {
                        node.shape = shape;
                    }
                } else {
                    let key = key.take().unwrap_or(at..at);
                    builder.open(key.clone(), key.start, at, shape);
                }
                closing.push(if byte == b'{' { b'}' } else { b']' });
                at += 1;
            }
            b'}' | b']' if !closing.is_empty() => {
                let Some(depth) = closing.iter().rposition(|close| *close == byte) else {
                    builder.error(at);
                    at += 1;
                    continue;
                };
                if depth + 1 < closing.len() {
                    // Brackets inside were never closed.
                    builder.error(at);
                }
                if let Some(key) = key.take() {
                    leaf(builder, key.clone(), key);
                }
                closing.truncate(depth);
                at += 1;
                builder.close_to(base + depth.saturating_sub(1), at);
                if closing.is_empty() {
                    return at;
                }
            }
            b',' if !closing.is_empty() => {
                if let Some(key) = key.take() {
                    leaf(builder, key.clone(), key);
                }
                at += 1;
            }
            _ => {
                let is_in_map = closing.last() == Some(&b'}');
                let end = if dialect == Dialect::Toml && is_in_map && key.is_none() {
                    let end = key_end(bytes, at, b'=');
                    let key = text[at..end].trim_end_matches([' ', '\t', '\r']);
                    at + key.len().max(1)
                } else {
                    scalar(bytes, at, dialect, !closing.is_empty())
                };
                if closing.is_empty() {
                    return end;
                }
                let after = skip_blank(bytes, end, dialect);
                let separator = if dialect == Dialect::Toml { b'=' } else { b':' };
                if key.is_none() && bytes.get(after) == Some(&separator) {
                    key = Some(at..end);
                    at = after + 1;
                    // `[a: 1]` is a map with one key in YAML. It is shown as such.
                    continue;
                }
                match key.take() {
                    Some(key) => leaf(builder, key, at..end),
                    None if is_in_map && dialect != Dialect::Yaml => {
                        builder.error(at);
                    }
                    None if is_in_map => leaf(builder, at..end, at..end),
                    None => leaf(builder, at..at, at..end),
                }
                at = end.max(at + 1);
            }
        }
    }
    builder.close_to(base, at);
    at
}

/// A node without parts.
fn leaf(builder: &mut Builder, key: Range<usize>, value: Range<usize>) {
    let start = if key.is_empty() {
        value.start
    } else {
        key.start
    };
    builder.open(key, start, value.start, Shape::Value);
    builder.close(value.end);
}

/// Passes over space, line breaks and comments.
pub(super) fn skip_blank(bytes: &[u8], mut at: usize, dialect: Dialect) -> usize {
    loop {
        match bytes.get(at) {
            Some(b' ' | b'\t' | b'\r' | b'\n') => at += 1,
            Some(b'#') if dialect != Dialect::Json => at = line_end(bytes, at),
            Some(b'/') if dialect == Dialect::Json => match bytes.get(at + 1) {
                Some(b'/') => at = line_end(bytes, at),
                Some(b'*') => {
                    let end = bytes[at + 2..].windows(2).position(|pair| pair == b"*/");
                    at = end.map_or(bytes.len(), |end| at + 2 + end + 2);
                }
                _ => return at,
            },
            // A byte order mark.
            Some(0xEF) if bytes[at..].starts_with(b"\xEF\xBB\xBF") => at += 3,
            _ => return at,
        }
    }
}

/// Where the line ends, before its break.
pub(super) fn line_end(bytes: &[u8], at: usize) -> usize {
    let end = bytes[at..].iter().position(|byte| *byte == b'\n');
    end.map_or(bytes.len(), |end| at + end)
}

/// The end of a string, number or word.
fn scalar(bytes: &[u8], at: usize, dialect: Dialect, is_in_brackets: bool) -> usize {
    let quote = bytes[at];
    if matches!(quote, b'"' | b'\'') {
        return string(bytes, at, dialect);
    }
    let mut end = at;
    while let Some(&byte) = bytes.get(end) {
        let is_end = match byte {
            b'\n' => true,
            b',' | b'}' | b']' => is_in_brackets,
            b'{' | b'[' => is_in_brackets && dialect != Dialect::Yaml,
            b':' => match dialect {
                Dialect::Json => true,
                Dialect::Yaml => bytes
                    .get(end + 1)
                    .is_none_or(|next| b" \t\r\n,}]".contains(next)),
                Dialect::Toml => false,
            },
            b'=' => dialect == Dialect::Toml,
            b'#' => {
                dialect == Dialect::Toml
                    || (dialect == Dialect::Yaml && end > at && bytes[end - 1] == b' ')
            }
            b'/' => dialect == Dialect::Json && matches!(bytes.get(end + 1), Some(b'/' | b'*')),
            b' ' | b'\t' | b'\r' => dialect == Dialect::Json,
            _ => false,
        };
        if is_end {
            break;
        }
        end += 1;
    }
    while end > at + 1 && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    end.max(at + 1)
}

/// The end of a string that starts with a quote.
pub(super) fn string(bytes: &[u8], at: usize, dialect: Dialect) -> usize {
    let quote = bytes[at];
    let is_long = dialect == Dialect::Toml && bytes[at..].starts_with(&[quote; 3]);
    let has_escapes = quote == b'"' || dialect == Dialect::Json;
    let mut end = at + if is_long { 3 } else { 1 };
    while let Some(&byte) = bytes.get(end) {
        if byte == b'\\' && has_escapes {
            end += 2;
        } else if is_long && bytes[end..].starts_with(&[quote; 3]) {
            // Up to two quotes can stand right before the end.
            let quotes = bytes[end..].iter().take(5);
            return end + quotes.take_while(|byte| **byte == quote).count();
        } else if byte == quote && !is_long {
            // Two of them stand for one in YAML.
            if dialect == Dialect::Yaml && quote == b'\'' && bytes.get(end + 1) == Some(&quote) {
                end += 2;
                continue;
            }
            return end + 1;
        } else if byte == b'\n' && !is_long && dialect != Dialect::Yaml {
            // The quote at the end is missing.
            return end;
        } else {
            end += 1;
        }
    }
    bytes.len()
}

/// Where a key of TOML ends, which can have several parts with quotes: at
/// `stop`, or at the end of the line.
pub(super) fn key_end(bytes: &[u8], mut at: usize, stop: u8) -> usize {
    while let Some(&byte) = bytes.get(at) {
        match byte {
            b'\n' => break,
            b'"' | b'\'' => at = string(bytes, at, Dialect::Json),
            byte if byte == stop => break,
            _ => at += 1,
        }
    }
    at.min(bytes.len())
}
