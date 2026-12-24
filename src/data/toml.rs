//! TOML. A table such as `[a.b]` is one node with that name, as tables do not
//! have to stand next to the ones around them. Those of an array `[[a]]` that
//! follow each other are its items, with the tables below them.

use super::flow::{self, Dialect, key_end, line_end, skip_blank};
use super::{Builder, Shape, Tree, plain_key};

/// `a.b.c` for the key `a."b".c`.
pub(super) fn plain_name(key: &str) -> String {
    let mut name = String::new();
    let mut at = 0;
    loop {
        let end = key_end(key.as_bytes(), at, b'.');
        name += &plain_key(key[at..end].trim());
        if end >= key.len() {
            return name;
        }
        name.push('.');
        at = end + 1;
    }
}

pub(super) fn parse(text: &str) -> Tree {
    let bytes = text.as_bytes();
    let mut builder = Builder::default();
    // The name of the array whose item is open.
    let mut array: Option<&str> = None;
    // Where the last thing ended, which the tables around it reach up to.
    let mut end = 0;
    let mut at = 0;
    loop {
        at = skip_blank(bytes, at, Dialect::Toml);
        let Some(&byte) = bytes.get(at) else {
            return builder.finish(end);
        };
        if byte == b'[' {
            let is_item = bytes.get(at + 1) == Some(&b'[');
            let marks = if is_item { 2 } else { 1 };
            let start = at + marks;
            let close = key_end(bytes, start, b']');
            let name = text[start..close].trim();
            let line_end = line_end(bytes, close);
            if bytes.get(close) != Some(&b']') || name.is_empty() {
                builder.error(at);
                at = line_end;
                continue;
            }
            let name_at = start + text[start..close].find(name).unwrap_or(0);
            let key = name_at..name_at + name.len();
            let is_below = |array: &str| {
                let rest = name.strip_prefix(array);
                rest.is_some_and(|rest| rest.starts_with('.'))
            };
            match array {
                Some(open) if is_item && open == name => builder.close_to(1, end),
                Some(open) if is_below(open) => {
                    builder.close_to(2, end);
                    if is_item {
                        // An array in an item is shown as tables of the same name.
                        builder.innermost().expect("the item is open").shape = Shape::Map;
                    }
                }
                _ => {
                    builder.close_to(0, end);
                    array = None;
                }
            }
            end = close + marks;
            if is_item && array.is_none() {
                builder.open(key, at, at, Shape::List);
                array = Some(name);
            } else if !is_item || array != Some(name) {
                builder.open(key, at, end, Shape::Map);
                at = end;
                continue;
            }
            builder.open(at..at, at, end, Shape::Map);
            at = end;
            continue;
        }
        let close = key_end(bytes, at, b'=');
        if bytes.get(close) != Some(&b'=') {
            builder.error(at);
            at = line_end(bytes, at).max(at + 1);
            continue;
        }
        let key = at..at + text[at..close].trim_end().len();
        let mut value = close + 1;
        while matches!(bytes.get(value), Some(b' ' | b'\t')) {
            value += 1;
        }
        builder.open(key, at, value, Shape::Value);
        if bytes.get(value).is_none_or(|byte| b"\r\n#".contains(byte)) {
            builder.error(at);
            end = value;
        } else {
            end = flow::value(text, value, Dialect::Toml, &mut builder);
        }
        builder.close(end);
        // Only a comment can follow.
        let rest = line_end(bytes, end);
        let after = text[end..rest].trim_start();
        if !after.is_empty() && !after.starts_with('#') {
            builder.error(end);
        }
        at = rest;
    }
}
