//! `ard read` of several files and ranges at once.

mod common;

use std::fs;
use std::path::Path;
use std::process::Output;

use common::{ard, directory, text};
use serde_json::{Value, json};

fn run(dir: &Path, args: &[&str]) -> Output {
    ard(args).current_dir(dir).output().unwrap()
}

/// Runs a command that must succeed and returns its standard output.
fn stdout(dir: &Path, args: &[&str]) -> String {
    let output = run(dir, args);
    assert_eq!(text(&output.stderr), "", "{args:?}");
    assert_eq!(output.status.code(), Some(0), "{args:?}");
    text(&output.stdout).to_owned()
}

fn read_json(dir: &Path, args: &[&str]) -> Value {
    let output = run(dir, &[&["read", "--json"], args].concat());
    serde_json::from_slice(&output.stdout).unwrap()
}

/// Files in which every line names its file and number.
fn files(name: &str) -> std::path::PathBuf {
    let dir = directory(name);
    for (file, count) in [("a.rs", 40), ("b.txt", 6), ("c d.rs", 90)] {
        let lines: String = (1..=count).map(|n| format!("{file} {n}\n")).collect();
        fs::write(dir.join(file), lines).unwrap();
    }
    dir
}

#[test]
fn each_file_gets_its_header_and_gaps_are_marked() {
    let dir = files("places_text");
    let expected = "\
a.rs | 2 ranges of 40 lines
3\ta.rs 3
4\ta.rs 4
--
9\ta.rs 9
b.txt:5-6 of 6
5\tb.txt 5
6\tb.txt 6
c d.rs:90 of 90
90\tc d.rs 90
";
    let args = ["a.rs:9,3-4", "b.txt:5-", "c d.rs:90"];
    assert_eq!(stdout(&dir, &[&["read"], &args[..]].concat()), expected);
    assert_eq!(stdout(&dir, &args), expected, "without the command name");
    // Ranges may be given one by one, and may overlap.
    let args = ["a.rs:3-4", "a.rs:9", "a.rs:4", "b.txt:5-9", "c d.rs:90-"];
    assert_eq!(stdout(&dir, &args), expected);
}

#[test]
fn one_range_is_the_same_as_with_options() {
    let dir = files("places_single");
    for (place, options) in [
        ("a.rs:5-9", &["-s", "5", "-e", "9"][..]),
        ("a.rs:7", &["-s", "7", "-n", "1"]),
        ("a.rs:30-", &["-s", "30"]),
        ("a.rs:41-50", &["-s", "41", "-e", "50"]),
        ("a.rs:9-5", &["-s", "9", "-e", "5"]),
    ] {
        for format in [&[][..], &["--json"], &["--max-chars", "30"]] {
            let short = run(&dir, &[&["read", place], format].concat());
            let long = run(&dir, &[&["read", "a.rs"], options, format].concat());
            assert_eq!(short, long, "{place} {format:?}");
        }
    }
}

#[test]
fn options_hold_for_every_file_without_lines_of_its_own() {
    let dir = files("places_options");
    let expected = "a.rs:2-3 of 40\n2\ta.rs 2\n3\ta.rs 3\nb.txt:2-3 of 6\n2\tb.txt 2\n3\tb.txt 3\n";
    assert_eq!(
        stdout(&dir, &["a.rs", "b.txt", "-s", "2", "-n", "2"]),
        expected
    );
    for (args, reason) in [
        (&["a.rs:2-3", "-n", "2"][..], "already says which lines"),
        (&["a.rs", "b.txt:2", "-s", "2"], "already says which lines"),
        (&["a.rs", "b.txt", "-s", "2", "--col", "2"], "one file"),
        (&["a.rs:2", "-s", "2", "--col", "2"], "one file"),
        (&["a.rs", "-"], "standard input"),
    ] {
        let output = run(&dir, &[&["read"], args].concat());
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(text(&output.stderr).contains(reason), "{output:?}");
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn a_file_with_such_a_name_is_read_whole() {
    let dir = files("places_names");
    // Windows does not have colons in names.
    if fs::write(dir.join("a.rs:2"), "itself\n").is_err() || cfg!(windows) {
        return;
    }
    assert_eq!(stdout(&dir, &["a.rs:2"]), "a.rs:2:1 of 1\n1\titself\n");
    assert_eq!(stdout(&dir, &["a.rs:3"]), "a.rs:3 of 40\n3\ta.rs 3\n");
}

#[test]
fn what_cannot_be_read_does_not_stop_the_others() {
    let dir = files("places_errors");
    fs::write(dir.join("x.png"), b"\x89PNG\0").unwrap();
    fs::write(dir.join("empty"), "").unwrap();
    let args = [
        "missing",
        "a.rs:1,50-60",
        "x.png",
        "empty",
        "b.txt:7",
        "b.txt",
        "-n",
    ];
    let output = run(&dir, &args[..6]);
    assert_eq!(output.status.code(), Some(2));
    let shown = text(&output.stdout);
    assert!(
        shown.starts_with("a.rs:1 of 40\n1\ta.rs 1\nempty | empty file\nb.txt:1-6 of 6\n"),
        "{shown}"
    );
    let errors: Vec<&str> = text(&output.stderr).lines().collect();
    assert_eq!(errors.len(), 4, "{errors:?}");
    assert!(errors[0].starts_with("error: cannot read 'missing': "));
    assert_eq!(
        errors[1..],
        [
            "error: start line 50 is past the end of 'a.rs', which has 40 lines",
            "error: 'x.png' is a binary file",
            "error: start line 7 is past the end of 'b.txt', which has 6 lines",
        ]
    );

    let json = read_json(&dir, &args[..6]);
    assert_eq!((&json["ok"], &json["error"]), (&json!(false), &Value::Null));
    let files = json["data"]["files"].as_array().unwrap();
    assert_eq!(files[0]["error"]["code"], "io");
    assert_eq!(files[1]["lines"][0]["text"], "a.rs 1");
    assert_eq!(files[1]["error"]["code"], "usage");
    assert_eq!(files[2]["error"]["code"], "binary");
    assert_eq!(files[3]["total_lines"], 0);
    assert_eq!(files[5]["end"], 6);
    assert!(files[5].get("error").is_none());

    // One file keeps the form it has with one range.
    let json = read_json(&dir, &["a.rs:1,50-60"]);
    assert_eq!(json["data"]["lines"][0]["n"], 1);
    assert_eq!(json["error"]["code"], "usage");
    let json = read_json(&dir, &["a.rs:50,60"]);
    assert_eq!((&json["data"], &json["ok"]), (&Value::Null, &json!(false)));
}

#[test]
fn all_places_share_one_budget_and_the_next_command_has_the_rest() {
    let dir = files("places_budget");
    let args = ["c d.rs:80-", "a.rs:1-3,20-", "missing", "b.txt"];
    let output = run(&dir, &[&args[..], &["--max-chars", "131"]].concat());
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let shown = text(&output.stdout);
    let hints: Vec<&str> = shown.lines().filter(|line| line.contains(": ")).collect();
    assert_eq!(
        hints,
        [
            if cfg!(windows) {
                r#"next: ard read "c d.rs:90-" "a.rs:1-3,20-" missing b.txt --max-chars 131"#
            } else {
                "next: ard read 'c d.rs:90-' a.rs:1-3,20- missing b.txt --max-chars 131"
            },
            if cfg!(windows) {
                r#"outline: ard outline "c d.rs""#
            } else {
                "outline: ard outline 'c d.rs'"
            },
        ],
        "{shown}"
    );
    let json = read_json(&dir, &[&args[..], &["--max-chars", "131"]].concat());
    assert_eq!(json["truncated"], true);
    let files = &json["data"]["files"];
    assert_eq!(files[0]["end"], 89);
    assert_eq!(files[1], json!({ "path": "a.rs", "skipped": true }));
    assert_eq!(files[3], json!({ "path": "b.txt", "skipped": true }));

    // Following the commands gives each line once, in both formats.
    let wanted: Vec<String> = (80..=90)
        .map(|n| format!("c d.rs {n}"))
        .chain((1..=3).chain(20..=40).map(|n| format!("a.rs {n}")))
        .chain((1..=6).map(|n| format!("b.txt {n}")))
        .collect();
    for max_chars in ["1", "13", "40", "41", "42", "160", "500", "12000"] {
        let mut command: Vec<String> = ["c d.rs:80-", "a.rs:1-3,20-", "b.txt"]
            .into_iter()
            .chain(["--max-chars", max_chars])
            .map(str::to_owned)
            .collect();
        let mut found = Vec::new();
        for round in 0.. {
            assert!(round < 200, "{command:?}");
            let args: Vec<&str> = command.iter().map(String::as_str).collect();
            let shown = stdout(&dir, &[&["read"], &args[..]].concat());
            let body = shown.lines().filter_map(|line| line.split_once('\t'));
            let body: Vec<String> = body.map(|(_, line)| line.to_owned()).collect();
            let size: usize = shown
                .lines()
                .filter(|line| line.contains('\t') || *line == "--")
                .map(|line| line.chars().count() + 1)
                .sum();
            let limit: usize = max_chars.parse().unwrap();
            assert!(limit < 40 || size <= limit, "{size}: {shown}");
            let json = read_json(&dir, &args);
            let data = &json["data"];
            let files = data["files"].as_array().cloned();
            let files = files.unwrap_or_else(|| vec![data.clone()]);
            let lines = files.iter().filter_map(|file| file["lines"].as_array());
            let lines: Vec<&str> = lines
                .flatten()
                .map(|line| line["text"].as_str().unwrap())
                .collect();
            assert_eq!(body, lines, "{command:?}");
            found.extend(body);
            let Some(next) = json["next"].as_array() else {
                break;
            };
            let next = next[2..].iter().map(|arg| arg.as_str().unwrap().to_owned());
            command = next.collect();
        }
        assert_eq!(found, wanted, "{max_chars}");
    }
}

#[test]
fn a_long_list_of_files_does_not_fill_the_next_command() {
    let dir = directory("places_many");
    let names: Vec<String> = (10..60).map(|n| format!("f{n}")).collect();
    for name in &names {
        fs::write(dir.join(name), "line\n").unwrap();
    }
    let args: Vec<&str> = names.iter().map(String::as_str).collect();
    let shown = stdout(&dir, &[&["--max-chars", "30", "read"], &args[..]].concat());
    let last: Vec<&str> = shown.lines().rev().take(2).collect();
    assert_eq!(
        last,
        [
            "then: 36 more files, from f24 on",
            "next: ard read f14 f15 f16 f17 f18 f19 f20 f21 f22 f23 --max-chars 30",
        ]
    );
}

#[test]
fn long_lines_are_completed_file_by_file() {
    let dir = directory("places_long");
    let long = "x".repeat(400);
    fs::write(dir.join("a"), format!("{long}\nb\n{long}\n")).unwrap();
    fs::write(dir.join("b"), format!("a\n{long}\n")).unwrap();
    let shown = stdout(&dir, &["a", "b"]);
    let hints: Vec<&str> = shown.lines().filter(|line| line.contains(": ")).collect();
    assert_eq!(
        hints,
        [
            "rest of line 1: ard read a -s 1 --col 301",
            "cut at the same column: 1 more line",
            "rest of line 2: ard read b -s 2 --col 301",
        ]
    );
    let json = read_json(&dir, &["a", "b"]);
    assert_eq!(
        json["next"],
        json!(["ard", "read", "a", "-s", "1", "--col", "301"])
    );
}

#[test]
fn code_can_be_printed_without_line_numbers() {
    let dir = files("places_plain");
    let expected = "\
a.rs:3-4 of 40
a.rs 3
a.rs 4
-- lines 9
a.rs 9
-- lines 39-40
a.rs 39
a.rs 40
b.txt:6 of 6
b.txt 6
";
    let places = ["a.rs:3-4,9,39-", "b.txt:6"];
    for option in ["-N", "--no-line-number"] {
        let args = [&places[..], &[option]].concat();
        assert_eq!(stdout(&dir, &args), expected);
    }
    // JSON does not change.
    let plain = [&places[..], &["-N"]].concat();
    assert_eq!(read_json(&dir, &plain), read_json(&dir, &places));
    assert_eq!(
        stdout(&dir, &["b.txt", "-N", "--max-chars", "17"]),
        "b.txt:1-2 of 6 | truncated\nb.txt 1\nb.txt 2\n--\n\
         next: ard read b.txt -s 3 --max-chars 17 -N\n"
    );
}

#[test]
fn commands_without_line_numbers_give_back_the_exact_text() {
    let dir = files("places_plain_next");
    let source = "one\n\n\n\tthree\n    four\n\n";
    fs::write(dir.join("a.rs"), source).unwrap();
    let rest: String = (20..=30).map(|n| format!("c d.rs {n}\n")).collect();
    for max_chars in ["12", "40", "12000"] {
        let mut args: Vec<String> = ["a.rs", "c d.rs:20-30", "-N", "--max-chars", max_chars]
            .map(str::to_owned)
            .to_vec();
        let mut found = String::new();
        for round in 0.. {
            assert!(round < 100, "{args:?}");
            let words: Vec<&str> = args.iter().map(String::as_str).collect();
            let shown = stdout(&dir, &[&["read"], &words[..]].concat());
            let code = shown.split("--\n").next().unwrap();
            let is_code = |line: &&str| !line.contains(" of ");
            let code: String = code.split_inclusive('\n').filter(is_code).collect();
            assert!(code.len() <= max_chars.parse().unwrap(), "{shown}");
            found += &code;
            let json = read_json(&dir, &words);
            let Some(next) = json["next"].as_array() else {
                break;
            };
            let next = next[2..].iter().map(|arg| arg.as_str().unwrap().to_owned());
            args = next.collect();
            assert!(args.contains(&"-N".to_owned()));
        }
        assert_eq!(found, source.to_owned() + &rest, "{max_chars}");
    }
}

#[test]
fn a_place_can_be_given_as_compilers_print_it() {
    let dir = files("places_column");
    fs::write(dir.join("Makefile"), "all:\n\ttrue\n").unwrap();
    let expected = "a.rs:9 of 40\n9\ta.rs 9\n";
    for args in [&["read", "a.rs:9:4"][..], &["a.rs:9:4"], &["a.rs:9:0"]] {
        assert_eq!(stdout(&dir, args), expected, "{args:?}");
    }
    let several = ["a.rs:9:4", "a.rs:3:1", "b.txt:5:2", "Makefile:2:2"];
    let plain = ["a.rs:9", "a.rs:3", "b.txt:5", "Makefile:2"];
    assert_eq!(stdout(&dir, &several), stdout(&dir, &plain));
    assert_eq!(read_json(&dir, &several), read_json(&dir, &plain));
    // The message names the file, not the file with a line.
    let output = run(&dir, &["read", "gone.rs:9:4"]);
    assert_eq!(output.status.code(), Some(2));
    let error = text(&output.stderr);
    assert!(
        error.starts_with("error: cannot read 'gone.rs': "),
        "{error}"
    );

    // Names with colons still win. Windows has no such files.
    if cfg!(unix) {
        fs::write(dir.join("a.rs:9"), "one\ntwo\n").unwrap();
        assert_eq!(stdout(&dir, &["a.rs:9:2"]), "a.rs:9:2 of 2\n2\ttwo\n");
        fs::write(dir.join("a.rs:9:2"), "three\n").unwrap();
        assert_eq!(stdout(&dir, &["a.rs:9:2"]), "a.rs:9:2:1 of 1\n1\tthree\n");
    }
}
