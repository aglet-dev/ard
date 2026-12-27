//! `ard search` end to end: what is searched, what is shown, and in what order.

mod common;

use std::fs;
use std::path::Path;
use std::process::Output;

#[path = "common/shell.rs"]
mod shell;

use common::{ard, directory, json_error, text};
use serde_json::{Value, json};

fn run(dir: &Path, args: &[&str]) -> Output {
    let mut command = ard(&[&["search"], args].concat());
    command.current_dir(dir).output().unwrap()
}

/// Runs a search that must succeed and returns its standard output.
fn stdout(dir: &Path, args: &[&str]) -> String {
    let output = run(dir, args);
    assert_eq!(text(&output.stderr), "", "{args:?}");
    assert_eq!(output.status.code(), Some(0), "{args:?}");
    text(&output.stdout).to_owned()
}

/// The same for a search that found something, but could not read all.
fn partly(dir: &Path, args: &[&str]) -> (String, String) {
    let output = run(dir, args);
    assert_eq!(output.status.code(), Some(2), "{args:?}");
    let (out, error) = (text(&output.stdout), text(&output.stderr));
    (out.to_owned(), error.to_owned())
}

fn search_json(dir: &Path, args: &[&str]) -> Value {
    serde_json::from_str(&stdout(dir, &[&["--json"], args].concat())).unwrap()
}

/// The message of a search that found nothing.
fn no_match(dir: &Path, args: &[&str]) -> String {
    let output = run(dir, args);
    assert_eq!(output.status.code(), Some(1), "{args:?}");
    assert_eq!(text(&output.stdout), "", "{args:?}");
    let message = text(&output.stderr).to_owned();
    assert!(message.starts_with("error: no match for "), "{message}");
    message
}

fn paths(json: &Value) -> Vec<&str> {
    let files = json["data"]["files"].as_array().unwrap();
    files.iter().map(|f| f["path"].as_str().unwrap()).collect()
}

/// Path, number and text of every line that matches, and of the others.
fn lines(json: &Value) -> [Vec<(String, u64, String)>; 2] {
    let mut sorted = [Vec::new(), Vec::new()];
    for file in json["data"]["files"].as_array().unwrap() {
        for line in file["lines"].as_array().unwrap() {
            let kind = usize::from(line["match_col"].is_null());
            sorted[kind].push((
                file["path"].as_str().unwrap().to_owned(),
                line["n"].as_u64().unwrap(),
                line["text"].as_str().unwrap().to_owned(),
            ));
        }
    }
    sorted
}

fn write(dir: &Path, name: &str, content: impl AsRef<[u8]>) {
    let path = dir.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// Continues a search with the command that each result names. Returns the
/// results.
fn follow(dir: &Path, args: &[&str]) -> Vec<Value> {
    let mut results = vec![search_json(dir, args)];
    while results.last().unwrap()["data"]["more"] == true {
        let next = results.last().unwrap()["next"].clone();
        let next: Vec<&str> = next.as_array().unwrap()[2..]
            .iter()
            .map(|arg| arg.as_str().unwrap())
            .collect();
        results.push(search_json(dir, &next));
        assert!(results.len() < 2000, "{next:?}");
    }
    results
}

#[test]
fn text_output_groups_matches_by_file_and_marks_context() {
    let dir = directory("search_text");
    write(&dir, "src/b.rs", "one\ntwo\nhit 1\nfour\nfive\nhit 2\n");
    write(&dir, "a.rs", "x\nx\nx\nx\nx\nx\nx\nx\nx\nhit 3\nhit 4");
    assert_eq!(
        stdout(&dir, &["hit"]),
        "4 matches in 2 files\n\
         a.rs\n\
         10:\thit 3\n\
         11:\thit 4\n\
         src/b.rs\n\
         3:\thit 1\n\
         6:\thit 2\n"
    );
    assert_eq!(
        stdout(&dir, &["hit", "src", "-C", "1", "-m", "1"]),
        "match 1 of 2 in 1 file | truncated\n\
         src/b.rs\n\
         2\ttwo\n\
         3:\thit 1\n\
         4\tfour\n\
         next: ard search hit src -C 1 -m 1 --skip 1\n"
    );
    assert_eq!(
        stdout(&dir, &["one|five", "src/b.rs", "-C", "1"]),
        "2 matches in 1 file\n\
         src/b.rs\n\
         1:\tone\n\
         2\ttwo\n\
         --\n\
         4\tfour\n\
         5:\tfive\n\
         6\thit 2\n"
    );
}

#[test]
fn json_output_has_the_documented_fields() {
    let dir = directory("search_json");
    write(&dir, "a b.rs", "first\n漢 hit \"x\"\nlast\nhit\n");
    let json = search_json(&dir, &["hit", "a b.rs", "-C", "1", "-m", "1"]);
    assert_eq!(
        json,
        json!({
            "schema": 1,
            "ok": true,
            "command": "search",
            "data": {
                "pattern": "hit",
                "path": "a b.rs",
                "paths": ["a b.rs"],
                "first_match": 1,
                "matches": 1,
                "more": true,
                "remaining_matches": 1,
                "total_matches": 2,
                "total_files": 1,
                "unreadable": 0,
                "files": [{
                    "path": "a b.rs",
                    "encoding": "utf-8",
                    "encoding_guessed": false,
                    "lines": [
                        { "n": 1, "match_col": null, "col": 1, "text": "first",
                          "truncated_chars": 0 },
                        { "n": 2, "match_col": 3, "col": 1, "text": "漢 hit \"x\"",
                          "truncated_chars": 0 },
                        { "n": 3, "match_col": null, "col": 1, "text": "last",
                          "truncated_chars": 0 },
                    ],
                }],
            },
            "truncated": true,
            "next": ["ard", "search", "hit", "a b.rs", "-C", "1", "-m", "1", "--skip", "1"],
            "error": null,
        })
    );
}

/// 40 files with 0 to 6 matches each, some of them on neighbouring lines.
fn scattered(dir: &Path) -> Vec<(String, u64, String)> {
    let mut matches = Vec::new();
    for file in 0..40_u64 {
        let name = format!("d{}/f{file:02}.txt", file % 4);
        let mut content = String::new();
        for n in 1..=30_u64 {
            let is_match = file % 7 > 0 && (n * (file % 7)) % 11 < 2 && n % 5 < 3;
            let line = if is_match { "hit" } else { "other" };
            let line = format!("{line} {n} in {file} {}", "漢".repeat((n % 4) as usize));
            if is_match {
                matches.push((name.clone(), n, line.clone()));
            }
            content += &line;
            content += "\n";
        }
        write(dir, &name, content);
    }
    matches.sort();
    matches
}

#[test]
fn following_the_next_commands_shows_every_match_once_in_path_order() {
    let dir = directory("search_follow");
    let expected = scattered(&dir);
    assert!(expected.len() > 100, "{}", expected.len());
    let files: std::collections::BTreeSet<_> = expected.iter().map(|line| &line.0).collect();
    let files = files.len();
    let limits: [&[&str]; 5] = [
        &["-m", "1000"],
        &["-m", "7"],
        &["-m", "1000", "--max-chars", "300"],
        &["-m", "9", "--max-chars", "250"],
        // No line fits, and still each search shows a match.
        &["--max-chars", "20"],
    ];
    for limits in limits {
        for context in ["0", "1", "4"] {
            let args = [&["^hit", "-C", context], limits].concat();
            let results = follow(&dir, &args);
            let mut left = expected.len();
            let shown = results.iter().flat_map(|json| {
                let [matches, _] = lines(json);
                assert_eq!(json["data"]["matches"], matches.len());
                left -= matches.len();
                assert_eq!(json["data"]["remaining_matches"], left, "{args:?}");
                assert_eq!(json["data"]["total_matches"], expected.len(), "{args:?}");
                assert_eq!(json["data"]["total_files"], files, "{args:?}");
                matches
            });
            let shown: Vec<_> = shown.collect();
            // Tiny budgets cut the text, but never leave a line out.
            assert_eq!(shown.len(), expected.len(), "{args:?}");
            for (shown, expected) in shown.iter().zip(&expected) {
                assert_eq!((&shown.0, shown.1), (&expected.0, expected.1), "{args:?}");
                assert!(expected.2.starts_with(&shown.2), "{args:?}");
            }
            for json in &results {
                let [_, context] = lines(json);
                assert!(context.iter().all(|line| line.2.starts_with("other")));
            }
        }
    }
}

#[test]
fn the_output_never_depends_on_timing() {
    let dir = directory("search_order");
    scattered(&dir);
    // A slow file early on, which later ones overtake.
    write(&dir, "a/slow.txt", "x".repeat(3_000_000) + "\nhit\n");
    for args in [
        &["hit"][..],
        &["hit", "-m", "1"],
        &["hit", "-m", "50", "-C", "2", "--max-chars", "900"],
        &["hit", "--skip", "30"],
    ] {
        let first = stdout(&dir, args);
        for _ in 0..25 {
            assert_eq!(stdout(&dir, args), first);
        }
    }
    let json = search_json(&dir, &["hit", "-m", "1"]);
    assert_eq!(paths(&json), ["a/slow.txt"]);
}

#[test]
fn directories_sort_by_name_among_the_files() {
    let dir = directory("search_sorting");
    for name in ["b/x", "b.txt", "a/z", "a/b/c", "C", "漢", "a-b", "é"] {
        write(&dir, name, "hit");
    }
    let json = search_json(&dir, &["hit"]);
    let expected = ["C", "a/b/c", "a/z", "a-b", "b/x", "b.txt", "é", "漢"];
    assert_eq!(paths(&json), expected);
}

#[test]
fn text_stays_within_the_budget_and_agrees_with_json() {
    let dir = directory("search_budget");
    scattered(&dir);
    for max_chars in ["60", "100", "101", "102", "500", "2000"] {
        for context in ["0", "1", "3", "100"] {
            for max_line_len in ["5", "300"] {
                let args = ["hit", "-C", context, "-m", "50", "--max-chars", max_chars];
                let args = [&args[..], &["--max-line-len", max_line_len]].concat();
                let text = stdout(&dir, &args);
                let body: Vec<&str> = text
                    .lines()
                    .skip(1)
                    .take_while(|line| !line.contains(": "))
                    .collect();
                let used: usize = body.iter().map(|line| line.chars().count() + 1).sum();
                assert!(used <= max_chars.parse().unwrap(), "{args:?}\n{text}");
                let json = search_json(&dir, &args);
                let [matches, others] = lines(&json);
                assert!(!matches.is_empty());
                let numbered = body.iter().filter(|line| line.contains('\t')).count();
                assert_eq!(numbered, matches.len() + others.len(), "{args:?}\n{text}");
                let next: Vec<&str> = json["next"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|arg| arg.as_str().unwrap())
                    .collect();
                assert!(text.contains(&next.join(" ")), "{text}\n{next:?}");
            }
        }
    }
}

#[test]
fn context_that_does_not_fit_is_reduced_evenly_and_can_be_read() {
    let dir = directory("search_lost_context");
    let content: String = (1..=99).map(|n| format!("line {n:02}\n")).collect();
    write(&dir, "f", content);
    assert_eq!(
        stdout(&dir, &["50", "-C", "20", "--max-chars", "50"]),
        "1 match in 1 file | truncated\n\
         f\n\
         49\tline 49\n\
         50:\tline 50\n\
         51\tline 51\n\
         all context of the first match: ard read f -s 30 -e 70 --max-chars 50\n"
    );
    let json = search_json(&dir, &["50", "-C", "20", "--max-chars", "50"]);
    let next = [
        "ard",
        "read",
        "f",
        "-s",
        "30",
        "-e",
        "70",
        "--max-chars",
        "50",
    ];
    assert_eq!(json["next"], json!(next));
    assert_eq!(json["truncated"], true);
    assert_eq!(json["data"]["more"], false);
}

#[test]
fn more_results_are_claimed_only_if_there_are_any() {
    let dir = directory("search_more");
    write(&dir, "a", "hit\nhit\n");
    write(&dir, "b", "hit\n");
    for (limit, more) in [("2", true), ("3", false), ("4", false)] {
        let json = search_json(&dir, &["hit", "-m", limit]);
        assert_eq!(json["data"]["more"], more, "{limit}");
        assert_eq!(json["truncated"], more, "{limit}");
        assert_eq!(json["next"].is_null(), !more, "{limit}");
    }
    let output = ard(&["search", "hit", "--json"])
        .current_dir(&dir)
        .env("ARD_MAX_MATCHES", "1")
        .output()
        .unwrap();
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    // A limit from the environment still applies without being named.
    assert_eq!(json["next"], json!(["ard", "search", "hit", "--skip", "1"]));

    assert_eq!(
        search_json(&dir, &["hit", "--skip", "2"])["data"]["first_match"],
        3
    );
    let error = json_error(&run(&dir, &["hit", "--skip", "3", "--json"]), "usage");
    let message = error["error"]["message"].as_str().unwrap();
    assert!(message.contains("only 3 matching lines"), "{message}");
}

#[test]
fn the_header_tells_how_much_is_left() {
    let dir = directory("search_total");
    write(&dir, "a", "hit\nhit hit\n");
    // Files above 1 MB and in other encodings are read in another way.
    let long = format!("{}\nhit\r\n", "x".repeat(99)).repeat(12_000);
    write(&dir, "b", &long);
    write(&dir, "c/d", b"\xFF\xFEh\0i\0t\0\n\0h\0i\0t\0");
    write(&dir, "e", "none");
    let header = |args: &[&str]| {
        let out = stdout(&dir, &[&["hit"], args].concat());
        out.lines().next().unwrap().to_owned()
    };
    assert_eq!(
        header(&[]),
        "matches 1-20 of 12004 in 2 of 3 files | truncated"
    );
    assert_eq!(
        header(&["--skip", "12000"]),
        "matches 12001-12004 of 12004 in 2 of 3 files"
    );
    assert_eq!(
        header(&["--skip", "1", "-m", "1"]),
        "match 2 of 12004 in 1 of 3 files | truncated"
    );
    // The budget ends the output before the limit does.
    assert_eq!(
        header(&["b", "--max-chars", "18"]),
        "matches 1-2 of 12000 in 1 file | truncated"
    );
}

#[test]
fn ignore_rules_hold_on_every_level_and_can_be_turned_off() {
    let dir = directory("search_ignore");
    for name in [
        "kept.rs",
        "build/out.rs",
        "deep/kept.rs",
        "deep/generated.rs",
        "deep/again.log",
        "noisy.log",
        "vendor/lib.rs",
        ".hidden.rs",
        ".config/x.rs",
        ".git/hooks/x",
    ] {
        write(&dir, name, "hit");
    }
    // There is no repository here, only its files.
    write(&dir, ".gitignore", "/build\n*.log\n");
    write(&dir, ".ignore", "vendor/\n");
    write(&dir, "deep/.gitignore", "generated.rs\n!again.log\n");

    let found = |args: &[&str]| -> Vec<String> {
        let json = search_json(&dir, &[&["^hit"], args].concat());
        paths(&json).into_iter().map(str::to_owned).collect()
    };
    assert_eq!(found(&[]), ["deep/again.log", "deep/kept.rs", "kept.rs"]);
    assert_eq!(
        found(&["--hidden"]),
        [
            ".config/x.rs",
            ".hidden.rs",
            "deep/again.log",
            "deep/kept.rs",
            "kept.rs"
        ]
    );
    assert_eq!(
        found(&["--no-ignore"]),
        [
            "build/out.rs",
            "deep/again.log",
            "deep/generated.rs",
            "deep/kept.rs",
            "kept.rs",
            "noisy.log",
            "vendor/lib.rs"
        ]
    );
    assert_eq!(found(&["--no-ignore", "--hidden"]).len(), 10);
    // Rules from above hold for a subdirectory, a file named is searched.
    assert_eq!(found(&["deep"]), ["deep/again.log", "deep/kept.rs"]);
    for name in ["noisy.log", "vendor/lib.rs", ".hidden.rs", ".git/hooks/x"] {
        assert_eq!(found(&[name]), [name]);
    }
}

#[test]
fn a_search_without_a_match_says_whether_ignore_rules_mattered() {
    let dir = directory("search_no_match");
    write(&dir, "a.rs", "text");
    write(&dir, ".git/HEAD", "wanted");
    write(&dir, ".hidden", "wanted");
    write(&dir, ".gitignore", "/build\n");
    assert_eq!(
        no_match(&dir, &["wanted"]),
        "error: no match for 'wanted'\n"
    );
    fs::create_dir(dir.join("build")).unwrap();
    assert!(!no_match(&dir, &["wanted"]).contains("--no-ignore"));
    write(&dir, "build/x", "wanted");
    assert_eq!(
        no_match(&dir, &["-i", "Wanted", "."]),
        "error: no match for 'Wanted'\n\
         ignore rules left out some files; to search them too: \
         ard search Wanted . -i --no-ignore\n"
    );
    assert!(!no_match(&dir, &["wanted", "a.rs"]).contains("--no-ignore"));
    assert!(!no_match(&dir, &["absent", "--no-ignore"]).contains("--no-ignore"));

    let output = run(&dir, &["absent", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["ok"], false);
    assert_eq!(json["command"], "search");
    assert_eq!(json["error"]["code"], "not_found");
    assert!(json["data"].is_null() && json["next"].is_null());
}

#[test]
fn patterns_written_for_grep_get_an_explanation() {
    let dir = directory("search_grep");
    write(&dir, "f", "foo\nbar(\nx = 11\n");
    let message = no_match(&dir, &[r"foo\|bar", "f", "-C", "2"]);
    assert!(message.contains("literal"), "{message}");
    #[cfg(unix)]
    assert!(
        message.contains("ard search 'foo|bar' f -C 2\n"),
        "{message}"
    );
    #[cfg(windows)]
    assert!(
        message.contains("ard search \"foo|bar\" f -C 2\n"),
        "{message}"
    );
    // The suggested command has matches, which are counted.
    write(
        &dir,
        "h",
        "Finished { id }\nStarted { id }\nget() + set(x)\n",
    );
    for (pattern, found, suggested) in [
        (r"Finished \{\|Started \{", 2, r"Finished \{|Started \{"),
        (r"Finished \{\|Started {", 0, r"Finished \{|Started \{"),
        (r"get\(\)\|bar\(", 2, r"get\(\)|bar\("),
        (r"\w+ \{\|=\d", 2, r"\w+ \{|=\d"),
        (r"Finished \{\|absent \{", 1, r"Finished \{|absent \{"),
        (r"o\{2\}", 1, "o{2}"),
    ] {
        let output = run(&dir, &[pattern, "--json", "--skip", "9"]);
        let json: Value = serde_json::from_slice(&output.stdout).unwrap();
        let message = json["error"]["message"].as_str().unwrap();
        assert!(message.contains(suggested), "{message}");
        if found > 0 {
            let lines = if found == 1 { "line:" } else { "lines:" };
            let count = format!("; this finds {found} matching {lines} ard search ");
            assert!(message.contains(&count), "{message}");
            let total = &search_json(&dir, &[suggested])["data"]["total_matches"];
            assert_eq!(*total, found, "{suggested}");
        }
    }
    let message = no_match(&dir, &[r"absent\|missing \{"]);
    assert!(
        message.ends_with("; 'absent|missing \\{' has no match either\n"),
        "{message}"
    );
    // These are about the character: as an operator it would find every line.
    for pattern in [r"^\| foo", r"foo \|$", r"a \|\| b", r"\| a \| b \|"] {
        assert_eq!(no_match(&dir, &[pattern]).lines().count(), 1, "{pattern}");
    }
    // Literal characters that are there are found without a word.
    write(&dir, "g", r"a|b");
    assert_eq!(paths(&search_json(&dir, &[r"a\|b"])), ["g"]);
    // With -F the pattern means what it says.
    assert!(!no_match(&dir, &[r"foo\|bar", "-F"]).contains("literal"));
    assert_eq!(paths(&search_json(&dir, &["a|b", "-F"])), ["g"]);
    assert_eq!(paths(&search_json(&dir, &["bar(", "-F"])), ["f"]);

    for (pattern, reason, translated) in [
        ("bar(", "unclosed group", Some(r"bar\(")),
        ("*x", "repetition", Some(r"\*x")),
        ("(?=x)", "look-around", None),
        (r"(x)\1", "backreferences", None),
        ("[x", "unclosed character class", None),
    ] {
        let json = json_error(&run(&dir, &[pattern, "--json"]), "usage");
        let message = json["error"]["message"].as_str().unwrap();
        assert!(message.contains(reason), "{message}");
        let is_missing = matches!(reason, "look-around" | "backreferences");
        let hint = ["unlike in grep", "GNU grep has it: grep -rnP "][usize::from(is_missing)];
        assert!(message.contains(hint), "{message}");
        if let Some(translated) = translated {
            assert!(message.contains(translated), "{message}");
        }
    }
    assert!(no_match(&dir, &[r"foo\nbar"]).contains("one line at a time"));
    assert!(!no_match(&dir, &[r"foo\\nbar"]).contains("one line at a time"));
}

#[test]
fn a_pattern_that_starts_with_a_dash_is_continued_with_a_double_dash() {
    let dir = directory("search_dash");
    write(&dir, "-f", "a->b\na->c\n");
    let args = ["-m", "1", "--json", "--", "->", "./-f"];
    let json: Value = serde_json::from_str(&stdout(&dir, &args)).unwrap();
    let next = &json["next"];
    assert_eq!(
        next,
        &json!([
            "ard", "search", "-m", "1", "--skip", "1", "--", "->", "./-f"
        ])
    );
    let next: Vec<&str> = next.as_array().unwrap()[2..]
        .iter()
        .map(|arg| arg.as_str().unwrap())
        .collect();
    assert!(stdout(&dir, &next).contains("a->c"));
}

#[test]
fn a_match_far_into_a_long_line_is_visible() {
    let dir = directory("search_long_line");
    let line = "é".repeat(50_000) + "needle" + &"y".repeat(49_994);
    write(
        &dir,
        "bundle.min.js",
        format!("first\r\n{line}\r\nlast\r\n"),
    );
    let out = stdout(&dir, &["needle"]);
    assert_eq!(
        out,
        format!(
            "1 match in 1 file | truncated\n\
             bundle.min.js\n\
             2:\t[truncated 49902 chars] ...{}needle{}... [truncated 49798 chars]\n\
             rest of line 2: ard read bundle.min.js -s 2 --col 50203\n",
            "é".repeat(98),
            "y".repeat(196),
        )
    );
    let json = search_json(&dir, &["needle"]);
    let line = &json["data"]["files"][0]["lines"][0];
    assert_eq!(line["match_col"], 50_001);
    assert_eq!(line["col"], 49_903);
    assert_eq!(line["truncated_chars"], 49_798);
    assert_eq!(json["next"][5], "--col");

    // Also where the budget is what limits the line.
    for max_chars in ["90", "100", "150", "299"] {
        let out = stdout(&dir, &["needle", "--max-chars", max_chars]);
        assert!(out.contains("needle"), "{out}");
        let line = out.lines().nth(2).unwrap().chars().count();
        let used = "bundle.min.js\n".len() + line + 1;
        assert!(used <= max_chars.parse().unwrap(), "{used}\n{out}");
    }
    assert!(stdout(&dir, &["needle", "--max-chars", "1"]).contains(" ...n... "));
    // A match at the end of the line leaves only its start to be read.
    let out = stdout(&dir, &["y$", "--max-line-len", "10"]);
    assert!(out.contains("] ...yyyyyyyyyy\n"), "{out}");
    assert!(out.contains("rest of line 2: ard read bundle.min.js -s 2 --col 1\n"));
}

#[test]
fn legacy_encodings_byte_order_marks_and_line_ends() {
    let dir = directory("search_encodings");
    let japanese = "// これは日本語の説明です。\r\nint 数量 = 1; // 在庫の数量\r\n";
    let chinese = "// 这是一个用来读取数据的函数，返回结果\nint n; // 库存数量不能为空\n";
    let utf16 = |text: &str| {
        let units = text.encode_utf16().flat_map(u16::to_le_bytes);
        [0xFF, 0xFE].into_iter().chain(units).collect::<Vec<u8>>()
    };
    write(&dir, "gbk.c", encoding_rs::GBK.encode(chinese).0);
    write(&dir, "sjis.c", encoding_rs::SHIFT_JIS.encode(japanese).0);
    write(&dir, "utf16.txt", utf16(japanese));
    write(&dir, "utf8-bom.txt", format!("\u{FEFF}{japanese}"));
    write(&dir, "utf8.txt", japanese);
    let json = search_json(&dir, &["数量$"]);
    assert_eq!(
        paths(&json),
        ["sjis.c", "utf16.txt", "utf8-bom.txt", "utf8.txt"]
    );
    for file in json["data"]["files"].as_array().unwrap() {
        assert_eq!(file["lines"][0]["n"], 2);
        assert_eq!(file["lines"][0]["text"], "int 数量 = 1; // 在庫の数量");
    }
    let names: Vec<_> = (0..4)
        .map(|i| &json["data"]["files"][i]["encoding"])
        .collect();
    assert_eq!(names, ["shift_jis", "utf-16le", "utf-8-bom", "utf-8"]);
    assert_eq!(paths(&search_json(&dir, &["库存数量"])), ["gbk.c"]);
    // The mark is not part of the first line.
    assert_eq!(paths(&search_json(&dir, &["^// これ"])).len(), 4);

    // A damaged file is still searched, like `ard read` shows it.
    let mut damaged = "漢字の説明文\n".repeat(5).into_bytes();
    damaged[1] = b'x';
    write(&dir, "damaged", damaged);
    let json = search_json(&dir, &["説明文", "damaged"]);
    assert_eq!(json["data"]["matches"], 5);
}

#[test]
fn large_files_are_searched_like_small_ones() {
    let dir = directory("search_large");
    let mut content = String::new();
    for n in 1..=60_000 {
        let word = if n % 20_000 == 1 { "hit" } else { "other" };
        content += &format!("{word} 漢 line {n} with some more text\r\n");
    }
    assert!(content.len() > 2_000_000);
    write(&dir, "large", &content);
    let [matches, context] = lines(&search_json(&dir, &["^hit.*text$", "-C", "2"]));
    let numbers =
        |lines: &[(String, u64, String)]| -> Vec<u64> { lines.iter().map(|line| line.1).collect() };
    assert_eq!(numbers(&matches), [1, 20_001, 40_001]);
    let around = [
        2, 3, 19_999, 20_000, 20_002, 20_003, 39_999, 40_000, 40_002, 40_003,
    ];
    assert_eq!(numbers(&context), around);
    assert_eq!(context[2].2, "other 漢 line 19999 with some more text");
}

#[test]
fn binary_files_are_skipped_unless_named() {
    let dir = directory("search_binary");
    write(&dir, "image.png", b"\x89PNG\r\n\x1a\n\0\0\0 hit");
    write(&dir, "text", "hit");
    write(&dir, "empty", "");
    assert_eq!(paths(&search_json(&dir, &["hit"])), ["text"]);
    json_error(&run(&dir, &["hit", "image.png", "--json"]), "binary");
    no_match(&dir, &["^", "empty"]);
}

#[test]
fn paths_that_cannot_be_searched_are_errors() {
    let dir = directory("search_errors");
    json_error(&run(&dir, &["x", "missing", "--json"]), "io");
    json_error(&run(&dir, &["x", "-m", "0", "--json"]), "usage");
    json_error(&run(&dir, &["--json"]), "usage");
    assert_eq!(run(&dir, &["x"]).status.code(), Some(1));
}

#[cfg(unix)]
#[test]
fn unusual_names_are_shown_so_that_a_shell_takes_them() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let dir = directory("search_names");
    for name in ["a b.rs", "it's", "two\nlines"] {
        write(&dir, name, "hit".to_owned() + &"x".repeat(400));
    }
    let latin = dir.join(OsStr::from_bytes(b"caf\xe9"));
    // Only Linux takes any bytes for a name.
    let has_latin = fs::write(latin, "hit").is_ok();
    let out = stdout(&dir, &["hit"]);
    for shown in ["\na b.rs\n", "\nit's\n", "\n$'two\\012lines'\n"] {
        assert!(out.contains(shown), "{out}");
    }
    if has_latin {
        assert!(out.contains("\n$'caf\\351'\n"), "{out}");
    }
    let command = out
        .lines()
        .find_map(|line| line.strip_prefix("rest of line 1: "));
    assert_eq!(command, Some("ard read 'a b.rs' -s 1 --col 301"));
}

#[cfg(unix)]
#[test]
fn links_are_not_followed_and_unreadable_files_are_mentioned() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = directory("search_links");
    write(&dir, "real/f", "hit");
    write(&dir, "secret", "hit");
    symlink("real", dir.join("link")).unwrap();
    symlink("real/f", dir.join("file_link")).unwrap();
    symlink("..", dir.join("real/loop")).unwrap();
    symlink("nowhere", dir.join("broken")).unwrap();
    let json = search_json(&dir, &["hit", "--no-ignore"]);
    assert_eq!(paths(&json), ["real/f", "secret"]);
    // A link that is named is followed.
    assert_eq!(paths(&search_json(&dir, &["hit", "link"])), ["link/f"]);
    assert_eq!(
        paths(&search_json(&dir, &["hit", "file_link"])),
        ["file_link"]
    );

    fs::set_permissions(dir.join("secret"), fs::Permissions::from_mode(0o0)).unwrap();
    if fs::File::open(dir.join("secret")).is_ok() {
        return; // Running as root.
    }
    let (out, error) = partly(&dir, &["hit"]);
    assert_eq!(out, "at least 1 match in 1 file\nreal/f\n1:\thit\n");
    assert!(
        error.starts_with("error: this could not be read: secret: "),
        "{error}"
    );
    // It counts even if it comes after what is shown.
    write(&dir, "real/f", "hit\nhit\nhit");
    let (out, error) = partly(&dir, &["hit", "-m", "1"]);
    let header = "match 1 of at least 3 in 1 file | truncated\n";
    assert!(out.starts_with(header), "{out}");
    assert!(
        error.starts_with("error: this could not be read: secret: "),
        "{error}"
    );
    let (json, _) = partly(&dir, &["hit", "--json"]);
    let json: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["data"]["unreadable"], 1);
    // What is wanted may be in there, so this is not "nothing found".
    let error = json_error(&run(&dir, &["absent", "--json"]), "io");
    let message = error["error"]["message"].as_str().unwrap();
    assert!(message.contains("could not be read"), "{message}");
}

#[test]
fn header_and_hints_stay_short_and_on_their_lines() {
    let dir = directory("search_header");
    let name = "long name ".repeat(15) + "end";
    write(
        &dir,
        &format!("{name}/f"),
        "x".repeat(900).as_str().to_owned() + "\nother\nx",
    );
    let pattern = format!("x|{}\n", "漢".repeat(300));
    let args = [&pattern, &name, "-C", "1", "-m", "1", "--max-chars", "300"];
    let out = stdout(&dir, &args);
    let (header, rest) = out.split_once('\n').unwrap();
    let labels = rest.lines().filter_map(|line| line.split_once(": ard "));
    let labels: Vec<&str> = labels.map(|(label, _)| label).collect();
    let expected = ["next", "all context of the first match", "rest of line 1"];
    assert_eq!(labels, expected, "{out}");
    let used: usize = labels.iter().map(|label| label.len() + 3).sum();
    assert!(header.chars().count() + used < 340, "{header}");
}

#[test]
fn searching_changes_nothing_on_disk() {
    let dir = directory("search_stateless");
    write(&dir, "a", "hit");
    let list = || -> Vec<_> {
        let entries = fs::read_dir(&dir).unwrap().map(Result::unwrap);
        entries
            .map(|entry| {
                (
                    entry.file_name(),
                    entry.metadata().unwrap().modified().unwrap(),
                )
            })
            .collect()
    };
    let before = list();
    stdout(&dir, &["hit"]);
    no_match(&dir, &["absent"]);
    assert_eq!(list(), before);
}

/// A type with a short and a long method, and a constant outside of it.
fn source() -> String {
    let calls = |count: usize| "        call();\n".repeat(count);
    format!(
        "const HIT: u8 = 1;\n\n\n\n\nimpl Reader {{\n    /// Opens it.\n    fn open() {{\n        hit();\n        \
         hit();\n    }}\n\n    fn long() {{\n{}        hit();\n{}    }}\n}}\n",
        calls(60),
        calls(60),
    )
}

#[test]
fn whole_functions_are_shown_once_with_all_their_matches() {
    let dir = directory("search_whole");
    write(&dir, "a.rs", source());
    write(&dir, "notes.txt", "1\n2\n3\n4\nhit\n6\n7\n8\n9\nhit\n");
    let expected = "\
5 matches in 2 files
a.rs
7\t    /// Opens it.
8\t    fn open() {
9:\t        hit();
10:\t        hit();
11\t    }
@@ method Reader::long, lines 13-135
71\t        call();
72\t        call();
73\t        call();
74:\t        hit();
75\t        call();
76\t        call();
77\t        call();
notes.txt
2\t2
3\t3
4\t4
5:\thit
6\t6
7\t7
8\t8
9\t9
10:\thit
";
    assert_eq!(stdout(&dir, &["hit", "-W"]), expected);
    // The next search goes on after the function, not inside of it.
    assert_eq!(
        stdout(&dir, &["hit", "-W", "-m", "1", "a.rs"]),
        "matches 1-2 of 3 in 1 file | truncated\na.rs\n7\t    /// Opens it.\n8\t    fn open() {\n\
         9:\t        hit();\n10:\t        hit();\n11\t    }\n\
         next: ard search hit a.rs -W -m 1 --skip 2\n"
    );
    let json = search_json(&dir, &["hit", "-W", "-C", "0", "a.rs"]);
    let parts = &json["data"]["files"][0]["parts"];
    assert_eq!(
        *parts,
        json!([
            { "start": 7, "end": 11, "symbol":
                { "kind": "method", "name": "Reader::open", "start": 7, "end": 11 } },
            { "start": 74, "end": 74, "symbol":
                { "kind": "method", "name": "Reader::long", "start": 13, "end": 135 } },
        ])
    );
    let json = search_json(&dir, &["hit"]);
    assert!(json["data"]["files"][0].get("parts").is_none());
}

#[test]
fn whole_functions_stay_within_the_budget_and_no_match_is_lost() {
    let dir = directory("search_whole_budget");
    for file in 0..6 {
        write(&dir, &format!("{file}.rs"), source());
        write(&dir, &format!("{file}.txt"), "a\nhit\nb\n\n\n\n\n\n\nhit");
    }
    let plain = search_json(&dir, &["hit", "-m", "999", "--max-chars", "99999"]);
    // A small budget shortens the lines.
    let places = |json: &Value| -> Vec<(String, u64)> {
        let [matches, _] = lines(json);
        matches.into_iter().map(|(path, n, _)| (path, n)).collect()
    };
    let wanted = places(&plain);
    assert_eq!(wanted.len(), 30);
    for max_chars in ["45", "80", "110", "300", "1000", "12000"] {
        for max_matches in ["1", "3", "999"] {
            let args = ["hit", "-W", "-m", max_matches, "--max-chars", max_chars];
            let mut found = Vec::new();
            for result in follow(&dir, &args) {
                let matches = places(&result);
                assert_eq!(result["data"]["matches"], matches.len(), "{result}");
                found.extend(matches);
            }
            assert_eq!(found, wanted, "{args:?}");
            let shown = stdout(&dir, &args);
            let body = shown
                .lines()
                .skip(1)
                .take_while(|line| line.contains('\t') || !line.contains(": "));
            let size: usize = body.map(|line| line.chars().count() + 1).sum();
            // The name of the function and the mark of a cut line need some room.
            let limit: usize = max_chars.parse().unwrap();
            assert!(limit < 100 || size <= limit, "{size}: {shown}");
        }
    }
}

#[test]
fn several_paths_are_searched_in_their_order() {
    let dir = directory("search_paths");
    write(&dir, "b/x", "hit");
    write(&dir, "a", "hit\nhit");
    write(&dir, "c", "none");
    let json = search_json(&dir, &["hit", "b", "a", "c"]);
    assert_eq!(paths(&json), ["b/x", "a"]);
    assert_eq!(json["data"]["paths"], json!(["b", "a", "c"]));
    let json = search_json(&dir, &["hit", "b", "a", "-m", "2"]);
    let next = ["ard", "search", "hit", "b", "a", "-m", "2", "--skip", "2"];
    assert_eq!(json["next"], json!(next));
    // What is missing does not hide what the others have.
    let (shown, error) = partly(&dir, &["hit", "gone", "a"]);
    assert_eq!(shown, "at least 2 matches in 1 file\na\n1:\thit\n2:\thit\n");
    assert!(
        error.starts_with("error: this could not be read: cannot read 'gone': "),
        "{error}"
    );
    let (shown, error) = partly(&dir, &["hit", "gone", "a", "--json"]);
    let json: Value = serde_json::from_str(&shown).unwrap();
    assert_eq!((&json["ok"], error.as_str()), (&json!(false), ""));
    assert_eq!(json["error"]["code"], "io");
    let message = json["error"]["message"].as_str().unwrap();
    assert!(message.contains("'gone'"), "{message}");
    assert_eq!(json["data"]["matches"], 2);
    // A match is all that is asked for here, as in grep.
    let output = run(&dir, &["hit", "gone", "a", "-q"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(text(&output.stderr), "");
    let error = json_error(&run(&dir, &["absent", "gone", "a", "--json"]), "io");
    assert!(error["error"]["message"].as_str().unwrap().contains("gone"));
}

/// Files with a match on several levels, some of them ignored or hidden.
fn mixed(dir: &Path) {
    write(dir, ".gitignore", "*.log\n/build/\n");
    for name in [
        "a.rs",
        "b.py",
        "lib/c.rs",
        "src/d.rs",
        "src/gen/e.rs",
        "src/gen/f.ts",
        "trace.log",
        "build/g.rs",
        ".env",
        ".ci/h.yml",
    ] {
        write(dir, name, "hit\nother\nhit hit\n");
    }
    write(dir, "none.rs", "other\n");
    write(dir, "one.txt", "Hit\nzip|\n");
}

#[test]
fn files_are_listed_without_lines_or_with_their_number_of_matches() {
    let dir = directory("search_list");
    mixed(&dir);
    assert_eq!(
        stdout(&dir, &["hit", "-l"]),
        "12 matches in 6 files\n\
         a.rs\n\
         b.py\n\
         lib/c.rs\n\
         src/d.rs\n\
         src/gen/e.rs\n\
         src/gen/f.ts\n"
    );
    // Lines are counted, as with grep, and what is about lines has no effect.
    let counts = "5 matches in 3 files\n\
                  lib/c.rs:2\n\
                  a.rs:2\n\
                  one.txt:1\n";
    let args = ["HIT", "-i", "-c", "lib", "a.rs", "one.txt"];
    assert_eq!(stdout(&dir, &args), counts);
    for more in [&["-W"][..], &["-C", "3"], &["-l"], &["--max-line-len", "2"]] {
        assert_eq!(stdout(&dir, &[&args, more].concat()), counts, "{more:?}");
    }
    let long = ["hit", "a.rs", "--count", "--files-with-matches"];
    assert_eq!(stdout(&dir, &long), "2 matches in 1 file\na.rs:2\n");
    assert_eq!(
        stdout(&dir, &["zip|", "-F", "-l"]),
        "1 match in 1 file\none.txt\n"
    );
    assert_eq!(
        no_match(&dir, &["absent", "a.rs", "-c"]),
        "error: no match for 'absent'\n"
    );
}

#[test]
fn a_list_of_files_goes_on_where_it_stopped() {
    let dir = directory("search_list_next");
    let expected = scattered(&dir);
    let mut files: Vec<&str> = expected.iter().map(|(path, ..)| path.as_str()).collect();
    files.dedup();
    // The limit of 20 is for lines.
    assert!(files.len() > 20);
    let all = search_json(&dir, &["hit", "-c"]);
    assert_eq!(paths(&all), files);
    for file in all["data"]["files"].as_array().unwrap() {
        let is_in = |(path, ..): &&(String, u64, String)| file["path"] == **path;
        assert_eq!(file["matches"], expected.iter().filter(is_in).count());
    }
    for args in [
        &["hit", "-l", "-m", "1"][..],
        &["hit", "-c", "-m", "7", "-W", "-C", "2"],
        &["hit", "-l", "--max-chars", "60"],
        &["hit", ".", "-c", "--max-chars", "1", "-g", "!*.absent"],
    ] {
        let results = follow(&dir, args);
        let listed: Vec<&str> = results.iter().flat_map(paths).collect();
        assert_eq!(listed, files, "{args:?}");
        for (index, result) in results.iter().enumerate() {
            let data = &result["data"];
            let before: usize = results[..index].iter().map(|r| paths(r).len()).sum();
            let left = files.len() - before - paths(result).len();
            assert_eq!(data["first_file"], before + 1);
            assert_eq!(data["remaining_files"], left);
            assert_eq!(data["more"], left > 0);
            assert_eq!(data["total_files"], files.len());
            assert_eq!(data["total_matches"], expected.len());
            assert_eq!(result["truncated"], left > 0);
            assert_eq!(result["next"].is_null(), left == 0);
        }
    }
    // The environment limits lines only.
    let mut command = ard(&["search", "hit", "-l"]);
    let output = command.current_dir(&dir).env("ARD_MAX_MATCHES", "1");
    let output = output.output().unwrap();
    assert_eq!(text(&output.stdout).lines().count(), files.len() + 1);

    // Text stops at the same file as JSON, within the budget.
    let args = ["hit", "-c", "--max-chars", "60"];
    let shown = stdout(&dir, &args);
    let lines: Vec<&str> = shown.lines().collect();
    let body = &lines[1..lines.len() - 1];
    assert_eq!(body.len(), paths(&search_json(&dir, &args)).len());
    assert!(
        body.iter()
            .map(|line| line.chars().count() + 1)
            .sum::<usize>()
            <= 60
    );
}

#[test]
fn the_first_line_of_a_list_tells_how_much_is_left() {
    let dir = directory("search_list_header");
    mixed(&dir);
    assert_eq!(
        stdout(&dir, &["hit", "src", "lib", "-l", "-m", "1"]),
        "file 1 of 4 with 8 matches | truncated\n\
         src/d.rs\n\
         next: ard search hit src lib -l -m 1 --skip 1\n"
    );
    assert_eq!(
        stdout(&dir, &["hit", "src", "lib", "-c", "--skip", "2"]),
        "files 3-4 of 4 with 8 matches\n\
         src/gen/f.ts:2\n\
         lib/c.rs:2\n"
    );
    let error = json_error(&run(&dir, &["hit", "-l", "--skip", "6", "--json"]), "usage");
    assert_eq!(
        error["error"]["message"],
        "cannot skip 6: there are only 6 files with a match"
    );
    let (shown, error) = partly(&dir, &["hit", "gone", "lib", "a.rs", "-l", "-m", "1"]);
    let header = "file 1 of at least 2 with at least 4 matches | truncated\n";
    assert!(shown.starts_with(header), "{shown}");
    assert!(
        error.starts_with("error: this could not be read: cannot read 'gone': "),
        "{error}"
    );
}

#[test]
fn json_lists_files_with_their_number_of_matches() {
    let dir = directory("search_list_json");
    mixed(&dir);
    let args = ["hit", "-l", "-m", "1", "-g", "*.{rs,py}"];
    let json = json!({
        "schema": 1,
        "ok": true,
        "command": "search",
        "data": {
            "pattern": "hit",
            "path": ".",
            "paths": ["."],
            "first_file": 1,
            "more": true,
            "remaining_files": 4,
            "total_matches": 10,
            "total_files": 5,
            "unreadable": 0,
            "files": [{ "path": "a.rs", "matches": 2 }]
        },
        "truncated": true,
        "next": [
            "ard", "search", "hit", "-l", "-m", "1", "--skip", "1", "-g", "*.{rs,py}"
        ],
        "error": null
    });
    assert_eq!(search_json(&dir, &args), json);
}

#[test]
fn globs_choose_the_files_to_search() {
    let dir = directory("search_globs");
    mixed(&dir);
    let found = |args: &[&str]| -> Vec<String> {
        let json = search_json(&dir, &[&["hit", "-l"], args].concat());
        paths(&json).into_iter().map(str::to_owned).collect()
    };
    let rust = ["a.rs", "lib/c.rs", "src/d.rs", "src/gen/e.rs"];
    assert_eq!(found(&["-g", "*.rs"]), rust);
    assert_eq!(found(&["--glob=*.rs", "-g", "!gen"]), rust[..3]);
    assert_eq!(found(&["-g", "src", "-g", "!src/gen"]), ["src/d.rs"]);
    assert_eq!(found(&["src", "-g", "gen/*.ts"]), ["src/gen/f.ts"]);
    let absolute = dir.join("src");
    let found_there = found(&[absolute.to_str().unwrap(), "-g", "src/*.rs"]);
    assert_eq!(found_there.len(), 1, "{found_there:?}");
    // It narrows a search, and never widens it.
    assert_eq!(found(&["-g", "*.rs", "--no-ignore"]).len(), 5);
    assert_eq!(
        found(&["-g", ".*", "-g", "*.py", "--hidden"]),
        [".env", "b.py"]
    );
    // A file or directory that is named is searched.
    assert_eq!(found(&["b.py", "lib", "-g", "*.ts", "-g", "c.*"]).len(), 2);
    assert_eq!(found(&["src/gen", "-g", "!gen"]).len(), 2);

    // Lines as well, with a command that goes on the same way.
    assert_eq!(
        stdout(&dir, &["hit", "-g", "*.rs", "-g", "!it's", "-m", "7"])
            .lines()
            .last(),
        Some(if cfg!(windows) {
            r#"next: ard search hit -m 7 --skip 7 -g "*.rs" -g "!it's""#
        } else {
            r"next: ard search hit -m 7 --skip 7 -g '*.rs' -g '!it'\''s'"
        })
    );
    let error = json_error(&run(&dir, &["hit", "-g", "*.{rs", "--json"]), "usage");
    let message = error["error"]["message"].as_str().unwrap();
    assert!(message.starts_with("invalid glob '*.{rs': "), "{message}");
}

#[test]
fn a_shell_runs_the_next_command_with_its_globs() {
    let sandbox = shell::Sandbox::new("search_globs_shell");
    let dir = sandbox.work();
    mixed(&dir);
    write(&dir, "-x/y.rs", "hit");
    // A shell would expand these, or take `!` for a command of its history.
    let globs = [
        "-g",
        "*.*",
        "-g",
        "!{lib,b.*}",
        "-g",
        "!src/[ g]en/*.ts",
        "--glob=-x",
    ];
    for shell in shell::shells() {
        let mut args: Vec<&str> = ["hit", "-l", "-m", "1"].into();
        args.extend(globs);
        let mut shown = stdout(&dir, &args);
        let mut files = Vec::new();
        loop {
            let lines: Vec<&str> = shown.lines().collect();
            files.push(lines[1].to_owned());
            let Some(next) = lines[2..].iter().find_map(|l| l.strip_prefix("next: ")) else {
                break;
            };
            let mut command = sandbox.command(Some(shell::Entry::Exec), &shell, next);
            let output = command.output().unwrap();
            assert_eq!(text(&output.stderr), "", "{next}");
            shown = text(&output.stdout).to_owned();
        }
        assert_eq!(files, ["-x/y.rs", "a.rs", "src/d.rs", "src/gen/e.rs"]);
    }
}

#[test]
fn a_search_without_a_match_says_whether_globs_are_the_reason() {
    let dir = directory("search_globs_hint");
    mixed(&dir);
    let quoted = |glob: &str| {
        let mark = if cfg!(windows) { '"' } else { '\'' };
        format!("{mark}{glob}{mark}")
    };
    assert_eq!(
        no_match(&dir, &["hit", "-l", "-g", "*.go"]),
        "error: no match for 'hit'; no file in the directories searched passes -g\n\
         without -g, this finds 12 matching lines in 6 files: ard search hit -l\n"
    );
    assert_eq!(
        no_match(&dir, &["Hit", "-g", "src"]),
        "error: no match for 'Hit' in the 3 files that -g lets through\n\
         without -g, this finds 1 matching line in 1 file: ard search Hit\n"
    );
    assert_eq!(
        no_match(&dir, &["absent", "-g", "*.py"]),
        "error: no match for 'absent' in the only file that -g lets through\n\
         there is no match without -g either\n"
    );
    // The files asked for are there, but left out for another reason.
    let message = no_match(&dir, &["hit", "-g", "*.log"]);
    let command = format!(
        "\nignore rules left out some files; to search them too: \
         ard search hit --no-ignore -g {}\n",
        quoted("*.log")
    );
    assert!(message.contains(&command), "{message}");
    let label = "\n-g matches hidden files, which were left out; to search them too: ";
    for (glob, options) in [(".env", "--hidden"), (".ci/", "--hidden")] {
        let message = no_match(&dir, &["hit", "-g", glob]);
        let command = format!("{label}ard search hit {options} -g {glob}\n");
        assert!(message.contains(&command), "{message}");
        stdout(&dir, &["hit", options, "-g", glob]);
    }
    write(&dir, ".gitignore", ".env\n*.log\n/build/\n");
    let message = no_match(&dir, &["hit", "-g", ".env"]);
    let command = format!("{label}ard search hit --no-ignore --hidden -g .env\n");
    assert!(message.contains(&command), "{message}");

    // Written for grep, and the globs may be wrong besides.
    let explanation = r"\| is a literal | here, and a plain | means 'or'";
    assert_eq!(
        no_match(&dir, &[r"hit\|x", "-g", "*.py"]),
        format!(
            "error: no match for 'hit\\|x' in the only file that -g lets through\n\
             {explanation}; this finds 2 matching lines: ard search {} -g {}\n",
            quoted("hit|x"),
            quoted("*.py")
        )
    );
    let message = no_match(&dir, &[r"hit\|x", "-g", "*.go"]);
    let command = format!(
        "\n{explanation}; without -g, this finds 12 matching lines: ard search {}\n",
        quoted("hit|x")
    );
    assert!(message.ends_with(&command), "{message}");
}
