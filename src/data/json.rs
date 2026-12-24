//! JSON, also with comments, and with several values one after the other.

use super::flow::{self, Dialect};
use super::{Builder, Shape, Tree};

pub(super) fn parse(text: &str) -> Tree {
    let mut builder = Builder::default();
    let bytes = text.as_bytes();
    let mut at = 0;
    loop {
        at = flow::skip_blank(bytes, at, Dialect::Json);
        match bytes.get(at) {
            None => return builder.finish(at),
            // Left over from brackets that do not fit.
            Some(b'}' | b']' | b',' | b':') => {
                builder.error(at);
                at += 1;
            }
            Some(_) => {
                builder.open(at..at, at, at, Shape::Value);
                at = flow::value(text, at, Dialect::Json, &mut builder);
                builder.close(at);
            }
        }
    }
}
