//! The JSON envelope as commands will use it: budget, data and envelope
//! together, checked by parsing the output.

use ard::budget::Budget;
use ard::config::{Config, OnInvalid};
use ard::model::{Envelope, Error, ErrorCode};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Serialize)]
struct Line {
    n: usize,
    text: String,
    truncated_chars: usize,
}

#[derive(Serialize)]
struct Body {
    lines: Vec<Line>,
}

/// Prints `source` under the given limits, the way a reading command would.
fn render(source: &[&str], max_chars: &str, max_line_len: &str) -> String {
    let config = Config::resolve(&Default::default(), OnInvalid::Reject, |name| match name {
        "ARD_MAX_CHARS" => Some(max_chars.into()),
        "ARD_MAX_LINE_LEN" => Some(max_line_len.into()),
        _ => None,
    })
    .unwrap();
    let mut budget = Budget::new(&config);
    let mut lines = Vec::new();
    for (index, text) in source.iter().enumerate() {
        let Some(shown) = budget.admit(0, text) else {
            break;
        };
        lines.push(Line {
            n: index + 1,
            text: shown.text.to_owned(),
            truncated_chars: shown.truncated_chars,
        });
    }
    let resume = (lines.len() + 1).to_string();
    let envelope = Envelope::success("read", Body { lines });
    if budget.is_truncated() {
        let next = ["ard", "read", "a b.rs", "-s", &resume].map(str::to_owned);
        envelope.truncated(Some(next.to_vec())).to_json()
    } else {
        envelope.to_json()
    }
}

#[test]
fn success_has_every_key_in_the_documented_order() {
    assert_eq!(
        render(&["use std::fs;"], "100", "100"),
        concat!(
            r#"{"schema":1,"ok":true,"command":"read","#,
            r#""data":{"lines":[{"n":1,"text":"use std::fs;","truncated_chars":0}]},"#,
            r#""truncated":false,"next":null,"error":null}"#
        )
    );
}

#[test]
fn truncation_keeps_the_json_valid_with_characters_that_need_escaping() {
    let source = ["\"漢\\\t\u{1}🦀 tail", "second", "third"];
    let output: Value = serde_json::from_str(&render(&source, "40", "6")).unwrap();
    assert_eq!(
        output,
        json!({
            "schema": 1,
            "ok": true,
            "command": "read",
            "data": { "lines": [
                { "n": 1, "text": "\"漢\\\t\u{1}🦀", "truncated_chars": 5 },
                { "n": 2, "text": "second", "truncated_chars": 0 },
            ] },
            "truncated": true,
            "next": ["ard", "read", "a b.rs", "-s", "3"],
            "error": null,
        })
    );
}

#[test]
fn failure_has_the_same_keys_and_no_data() {
    let error = Error::new(ErrorCode::NotFound, "no symbol named \"open\"");
    let output = Envelope::failure(Some("symbol"), error).to_json();
    assert_eq!(
        serde_json::from_str::<Value>(&output).unwrap(),
        json!({
            "schema": 1,
            "ok": false,
            "command": "symbol",
            "data": null,
            "truncated": false,
            "next": null,
            "error": { "code": "not_found", "message": "no symbol named \"open\"" },
        })
    );
}
