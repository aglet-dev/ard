//! `ard symbol` without a file, and with several names.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::{ard, directory, text};
use serde_json::{Value, json};

fn write(dir: &Path, files: &[(&str, &str)]) {
    for (path, content) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
}

/// Exit code, stdout and stderr, with `/` in paths and no quotes around them,
/// which commands have on Windows.
fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let output = ard(args).current_dir(dir).output().unwrap();
    let text = |bytes| {
        let text = text(bytes).replace('\\', "/");
        if cfg!(windows) {
            text.replace('"', "")
        } else {
            text
        }
    };
    let code = output.status.code().unwrap();
    (code, text(&output.stdout), text(&output.stderr))
}

fn run_json(dir: &Path, args: &[&str]) -> (i32, Value) {
    let output = ard(args).arg("--json").current_dir(dir).output().unwrap();
    assert_eq!(text(&output.stderr), "", "{args:?}");
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["schema"], 1);
    assert_eq!(json["ok"], output.status.success());
    (output.status.code().unwrap(), json)
}

const FILES: [(&str, &str); 5] = [
    (
        "src/a.rs",
        "struct Reader;\n\nimpl Reader {\n    fn open() {}\n    fn only() {\n        1\n    }\n}\n",
    ),
    (
        "src/b.rs",
        "struct Writer;\n\nimpl Writer {\n    fn open() {}\n}\n",
    ),
    (
        "src/use.rs",
        "fn main() {\n    let limit = 1;\n    Reader.open();\n}\n",
    ),
    ("other/c.py", "def open():\n    pass\n"),
    ("notes.txt", "fn in_text() {}\n"),
];

fn project(name: &str) -> PathBuf {
    let dir = directory(name);
    write(&dir, &FILES);
    dir
}

#[test]
fn a_name_is_found_wherever_it_is_defined() {
    let dir = project("lookup_one");
    for args in [
        &["symbol", "only"][..],
        &["symbol", ".", "Reader.only"],
        &["symbol", "src", "only"],
    ] {
        let (code, out, _) = run(&dir, args);
        assert_eq!(code, 0);
        let expected =
            "src/a.rs:5-7 | method Reader::only\n5\t    fn only() {\n6\t        1\n7\t    }\n";
        assert_eq!(out, expected, "{args:?}");
    }
    // The same as when the file is named, but for the path with `--json`.
    let file = Path::new("src").join("a.rs");
    let file = file.to_str().unwrap();
    for options in [&[][..], &["-N"], &["--json"], &["--max-chars", "30"]] {
        let with = |start: &[&str]| run(&dir, &[start, options].concat());
        assert_eq!(with(&["symbol", "only"]), with(&["symbol", file, "only"]));
    }
}

#[test]
fn several_symbols_with_the_name_are_listed() {
    let dir = project("lookup_several");
    let (code, out, error) = run(&dir, &["symbol", "open"]);
    assert_eq!((code, out.as_str()), (3, ""));
    assert_eq!(
        error,
        "error: 'open' is the name of 3 symbols in '.'\n\
         other/c.py:1-2\tfunction open\n\
         src/a.rs:4\tmethod Reader::open\n\
         src/b.rs:4\tmethod Writer::open\n\
         select one: ard symbol other/c.py open --line 1\n"
    );
    // Overloads differ in nothing but the signature.
    write(
        &dir,
        &[(
            "A.java",
            "class A {\n  void go() {}\n  void go(int n) {}\n}\n",
        )],
    );
    let (_, _, error) = run(&dir, &["symbol", "go"]);
    assert!(
        error.contains("\nA.java:3\tmethod A::go | void go(int n)\n"),
        "{error}"
    );
    let (code, json) = run_json(&dir, &["symbol", "src", "open"]);
    assert_eq!((code, &json["error"]["code"]), (3, &json!("ambiguous")));
    let data = &json["data"];
    assert_eq!(
        (&data["path"], &data["total_candidates"]),
        (&json!("src"), &json!(2))
    );
    assert_eq!(data["candidates"][1]["name"], "Writer::open");
    assert_eq!(json["truncated"], false);

    // A longer name, the outermost one and a directory each tell them apart.
    for (args, path) in [
        (&["symbol", "Writer::open"][..], "src/b.rs:4"),
        (&["symbol", "::open"], "other/c.py:1-2"),
        (&["symbol", "other", "open"], "other/c.py:1-2"),
    ] {
        let (code, out, _) = run(&dir, args);
        assert_eq!(code, 0);
        assert!(out.starts_with(path), "{args:?}: {out}");
    }
}

#[test]
fn long_lists_of_candidates_are_continued() {
    let dir = directory("lookup_many");
    for n in 0..45 {
        write(&dir, &[(&format!("f{n:02}.rs"), "fn same() {}\n")]);
    }
    let mut seen = Vec::new();
    let mut args = vec!["symbol".to_owned(), "same".to_owned()];
    loop {
        let call: Vec<&str> = args.iter().map(String::as_str).collect();
        let (code, json) = run_json(&dir, &call);
        assert_eq!(code, 3);
        for one in json["data"]["candidates"].as_array().unwrap() {
            seen.push(one["path"].as_str().unwrap().to_owned());
        }
        let Some(next) = json["next"].as_array() else {
            break;
        };
        let next: Vec<String> = next
            .iter()
            .skip(1)
            .map(|arg| arg.as_str().unwrap().to_owned())
            .collect();
        let (_, _, error) = run(&dir, &call);
        assert!(
            error.contains(&format!("\nnext: ard {}\n", next.join(" "))),
            "{error}"
        );
        args = next;
    }
    let expected: Vec<String> = (0..45).map(|n| format!("f{n:02}.rs")).collect();
    assert_eq!(seen, expected);
    let (code, _, error) = run(&dir, &["symbol", "same", "--skip", "45"]);
    assert_eq!(code, 2);
    assert!(error.contains("cannot skip 45"), "{error}");
}

#[test]
fn a_name_that_is_not_defined_leads_on() {
    let dir = project("lookup_none");
    let (code, _, error) = run(&dir, &["symbol", "onyl"]);
    assert_eq!(code, 1);
    assert_eq!(
        error,
        "error: no symbol 'onyl' in '.'\nsimilar: Reader::only (src/a.rs:5-7)\n"
    );
    let (code, json) = run_json(&dir, &["symbol", "onyl"]);
    assert_eq!((code, &json["error"]["code"]), (1, &json!("not_found")));
    assert_eq!(json["data"]["similar"][0]["start"], 5);

    // It exists, but is nothing that is listed.
    let (_, _, error) = run(&dir, &["symbol", "src", "limit"]);
    assert_eq!(
        error,
        "error: no symbol 'limit' in 'src', but the word is in 1 source file\n\
         where it is used: ard search limit src\n"
    );
    let (_, _, error) = run(&dir, &["symbol", "in_text"]);
    assert_eq!(error, "error: no symbol 'in_text' in '.'\n");

    write(
        &dir,
        &[
            (".gitignore", "/gen\n"),
            ("gen/g.rs", "fn made() {}\n"),
            ("docs/a.txt", ""),
        ],
    );
    let (_, _, error) = run(&dir, &["symbol", "made"]);
    assert!(
        error.ends_with("too: ard symbol made --no-ignore\n"),
        "{error}"
    );
    assert_eq!(run(&dir, &["symbol", "made", "--no-ignore"]).0, 0);
    let (code, _, error) = run(&dir, &["symbol", "docs", "made"]);
    assert_eq!(code, 1);
    assert!(
        error.contains("no source files that ard can parse"),
        "{error}"
    );
}

#[test]
fn what_other_files_add_to_a_symbol_is_mentioned() {
    let dir = directory("lookup_elsewhere");
    write(
        &dir,
        &[
            ("io.h", "int open_it(void);\nint declared(void);\n"),
            ("io.c", "int open_it(void) {\n    return 1;\n}\n"),
            ("Cart.swift", "struct Cart {\n}\n"),
            (
                "Cart+Price.swift",
                "extension Cart {\n    func price() {}\n}\n",
            ),
        ],
    );
    let (code, out, _) = run(&dir, &["symbol", "open_it", "-N"]);
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "io.c:1-3 | function open_it\nint open_it(void) {\n    return 1;\n}\n--\n\
         see also: io.h:1 function\n"
    );
    let (_, out, _) = run(&dir, &["symbol", "Cart"]);
    assert!(out.starts_with("Cart.swift:1-2 | struct Cart\n"), "{out}");
    assert!(
        out.ends_with("see also: Cart+Price.swift:1-3 extension\n"),
        "{out}"
    );
    let (_, json) = run_json(&dir, &["symbol", "Cart"]);
    assert_eq!(
        json["data"]["elsewhere"],
        json!([{"path": "Cart+Price.swift", "kind": "extension", "name": "Cart", "start": 1, "end": 3}])
    );
    // Only declared: then that is the symbol.
    assert!(
        run(&dir, &["symbol", "declared"])
            .1
            .starts_with("io.h:2 | ")
    );
}

#[test]
fn several_names_share_one_budget() {
    let dir = project("lookup_names");
    let (code, out, _) = run(&dir, &["symbol", "Writer", "only"]);
    assert_eq!(code, 0);
    let one = |name| run(&dir, &["symbol", name]).1;
    assert_eq!(out, one("Writer") + &one("only"));
    // The order is that of the names, in a file as well.
    let (_, out, _) = run(&dir, &["symbol", "src/a.rs", "only", "Reader"]);
    assert_eq!(out, one("only") + &one("Reader"));

    // What does not fit can be read by its lines.
    let (code, out, _) = run(
        &dir,
        &["symbol", "only", "main", "Writer", "--max-chars", "35"],
    );
    assert_eq!(code, 0);
    let next = out.lines().last().unwrap();
    if cfg!(not(windows)) {
        let expected = "next: ard read src/a.rs:7 src/use.rs:1-4 src/b.rs:1 --max-chars 35";
        assert_eq!(next, expected, "{out}");
    }
    let (_, json) = run_json(
        &dir,
        &["symbol", "only", "main", "Writer", "--max-chars", "35"],
    );
    let symbols = &json["data"]["symbols"];
    assert_eq!(symbols[0]["remaining_lines"], 2);
    assert_eq!(
        (&symbols[1]["skipped"], &symbols[1]["symbol"]["name"]),
        (&json!(true), &json!("main"))
    );
    assert_eq!(json["truncated"], true);

    // Those that are not found do not keep the others from being printed.
    let (code, out, error) = run(&dir, &["symbol", "only", "open", "nothing_like_it"]);
    assert_eq!(code, 3);
    assert_eq!(out, one("only"));
    assert!(
        error.starts_with("error: 'open' is the name of 3 symbols"),
        "{error}"
    );
    assert!(
        error.contains("\nerror: no symbol 'nothing_like_it'"),
        "{error}"
    );
    let (_, json) = run_json(&dir, &["symbol", "only", "nothing_like_it"]);
    assert_eq!(json["error"], Value::Null);
    assert_eq!(json["data"]["symbols"][1]["name"], "nothing_like_it");
    assert_eq!(json["data"]["symbols"][1]["error"]["code"], "not_found");
}

#[test]
fn a_path_is_told_from_a_name() {
    let dir = project("lookup_arguments");
    write(&dir, &[("only/d.rs", "fn inside() {}\n")]);
    // A single argument is a name, even if there is a directory of that name.
    assert_eq!(run(&dir, &["symbol", "only"]).0, 0);
    // Of several, the first is the directory, unless one stands before it.
    let (code, _, error) = run(&dir, &["symbol", "only", "Writer"]);
    assert_eq!(code, 1);
    assert!(
        error.starts_with("error: no symbol 'Writer' in 'only'"),
        "{error}"
    );
    assert_eq!(run(&dir, &["symbol", ".", "only", "Writer"]).0, 0);

    // What can only be a path is never looked up as a name.
    for args in [
        &["symbol", "src/a.rs"][..],
        &["symbol", "a.rs"],
        &["symbol", "src/"],
    ] {
        let (code, _, error) = run(&dir, args);
        assert_eq!(code, 2, "{args:?}");
        assert!(error.contains("add the name of a symbol"), "{error}");
    }
    for args in [
        &["symbol", "missing.rs", "open"][..],
        &["symbol", "missing/dir", "open"],
    ] {
        let (code, _, error) = run(&dir, args);
        assert_eq!(code, 2, "{args:?}");
        assert!(error.starts_with("error: cannot read 'missing"), "{error}");
    }
    // In the order of grep, the path comes last.
    let expected = run(&dir, &["symbol", "src/a.rs", "open", "only"]);
    assert_eq!(expected.0, 0);
    assert_eq!(run(&dir, &["symbol", "open", "only", "src/a.rs"]), expected);
    for path in ["missing.rs", "missing/"] {
        let (code, _, error) = run(&dir, &["symbol", "open", path]);
        assert_eq!(code, 2, "{path}");
        assert!(error.starts_with("error: cannot read 'missing"), "{error}");
    }
    for args in [&["symbol", ""][..], &["symbol", "src", "::"]] {
        let (code, _, error) = run(&dir, args);
        assert_eq!(code, 2, "{args:?}");
        assert!(error.contains("is no name of a symbol"), "{error}");
    }
    // A line is only a line of one file.
    for args in [
        &["symbol", "open", "--line", "4"][..],
        &["symbol", "src/a.rs", "open", "only", "--line", "4"],
    ] {
        let (code, _, error) = run(&dir, args);
        assert_eq!(code, 2, "{args:?}");
        assert!(error.contains("--line"), "{error}");
    }
}

#[test]
fn a_directory_can_come_last_unless_a_symbol_has_its_name() {
    let dir = project("lookup_directory_last");
    for names in [&["Writer"][..], &["Reader", "Writer"], &["absent"]] {
        let first = run(&dir, &[&["symbol", "src"], names].concat());
        let last = run(&dir, &[&["symbol"], names, &["src"]].concat());
        assert_eq!(first, last);
        assert!(!last.2.contains("'src' "), "{}", last.2);
    }
    let (_, json) = run_json(&dir, &["symbol", "Writer", "other"]);
    assert_eq!(json["data"]["path"], "other");
    assert_eq!(json["data"]["total_candidates"], 0);

    // `only` is a function, so both are names, as they have always been.
    write(&dir, &[("only/d.rs", "fn inside() {}\n")]);
    let (code, out, note) = run(&dir, &["symbol", "Writer", "only"]);
    assert_eq!(code, 0);
    assert!(out.contains("fn only()") && out.contains("struct Writer"));
    assert_eq!(
        note,
        "note: 'only' was taken for the name of a symbol; to look in the directory: \
         ard symbol only Writer\n"
    );
    // Not the last one, and there can only be one.
    let (code, _, error) = run(&dir, &["symbol", "open", "src", "other"]);
    assert_eq!(code, 1);
    assert!(
        error.contains("no symbol 'src' in 'other'; it is a directory, but one path"),
        "{error}"
    );
}

#[test]
fn text_in_other_encodings_is_searched() {
    let dir = directory("lookup_encodings");
    let utf16 = |text: &str| -> Vec<u8> {
        let units = "\u{FEFF}"
            .encode_utf16()
            .chain(text.encode_utf16().collect::<Vec<_>>());
        units.flat_map(u16::to_le_bytes).collect()
    };
    fs::write(dir.join("a.cs"), utf16("class Wide {}\n")).unwrap();
    fs::write(dir.join("b.rs"), "\u{FEFF}fn marked() {}\n").unwrap();
    fs::write(dir.join("c.py"), "class 注文:\n    pass\n").unwrap();
    // Shift_JIS.
    let mut japanese = b"# ".to_vec();
    for _ in 0..20 {
        japanese.extend(b"\x92\x8d\x95\xb6\x82\xf0\x8e\xf3\x82\xaf\x82\xe9");
    }
    japanese.extend(b"\ndef old():\n    pass\n");
    fs::write(dir.join("d.py"), japanese).unwrap();
    for (name, file) in [
        ("Wide", "a.cs"),
        ("marked", "b.rs"),
        ("注文", "c.py"),
        ("old", "d.py"),
    ] {
        let (code, out, error) = run(&dir, &["symbol", name]);
        assert_eq!(code, 0, "{error}");
        assert!(out.starts_with(file), "{out}");
    }
}

#[cfg(feature = "markdown")]
#[test]
fn headings_are_found_if_no_code_has_the_name() {
    let dir = project("lookup_headings");
    let text = "# Reader\n\n## How to open it\n\nText.\n\n## only\n";
    write(&dir, &[("README.md", text)]);
    let (code, out, _) = run(&dir, &["symbol", "How to open it"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("README.md:3-5 | section "), "{out}");
    // Neither ambiguous nor hidden by the document.
    for name in ["only", "Reader"] {
        assert!(run(&dir, &["symbol", name]).1.starts_with("src/a.rs:"));
    }
    // In a directory, the start of a heading is not enough.
    assert_eq!(run(&dir, &["symbol", "How to"]).0, 1);
    assert_eq!(run(&dir, &["symbol", "README.md", "How to"]).0, 0);
}

#[test]
fn a_line_stands_for_the_function_around_it() {
    let dir = project("lookup_lines");
    let expected = run(&dir, &["symbol", "src/a.rs", "only"]);
    assert_eq!(expected.0, 0);
    for place in ["src/a.rs:5", "src/a.rs:6", "src/a.rs:6:9", "src/a.rs:7:0"] {
        assert_eq!(run(&dir, &["symbol", place]), expected, "{place}");
    }
    let json = |args: &[&str]| run_json(&dir, args);
    assert_eq!(
        json(&["symbol", "src/a.rs:6"]),
        json(&["symbol", "src/a.rs", "only"])
    );
    // Outside of its methods, a type is the innermost.
    let (_, out, _) = run(&dir, &["symbol", "src/a.rs:3"]);
    assert!(out.starts_with("src/a.rs:3-8 | impl Reader\n"), "{out}");

    // Each function is printed once, in the order of the lines.
    let args = [
        "src/use.rs:2:5",
        "src/a.rs:6,4",
        "src/use.rs:3",
        "src/a.rs:5:1",
    ];
    let (code, out, error) = run(&dir, &[&["symbol"], &args[..]].concat());
    assert_eq!((code, error.as_str()), (0, ""));
    let headers: Vec<&str> = out.lines().filter(|line| line.contains(" | ")).collect();
    assert_eq!(
        headers,
        [
            "src/use.rs:1-4 | function main",
            "src/a.rs:5-7 | method Reader::only",
            "src/a.rs:4 | method Reader::open",
        ]
    );
    let (_, json) = run_json(&dir, &[&["symbol"], &args[..]].concat());
    assert_eq!(json["data"]["symbols"].as_array().unwrap().len(), 3);
    // Two questions get a list, whatever the answer is.
    let (_, json) = run_json(&dir, &["symbol", "src/a.rs:5,6"]);
    assert_eq!(json["data"]["symbols"][0]["symbol"]["name"], "Reader::only");
}

#[test]
fn of_a_long_function_the_part_around_the_line_is_shown() {
    let dir = directory("lookup_lines_long");
    let steps = |from: usize, to: usize| -> String {
        (from..=to).map(|n| format!("    step({n});\n")).collect()
    };
    let text = format!(
        "fn long() {{\n{}    for one in all {{\n{}    }}\n{}}}\n",
        steps(2, 99),
        steps(101, 118),
        steps(120, 249)
    );
    write(&dir, &[("a.rs", &text)]);
    let header = |args: &[&str]| {
        let (code, out, _) = run(&dir, args);
        assert_eq!(code, 0, "{args:?}");
        let headers = out.lines().filter(|line| line.contains(" | "));
        headers.map(str::to_owned).collect::<Vec<_>>()
    };
    assert_eq!(
        header(&["symbol", "a.rs:110:9"]),
        ["a.rs:100-119 | block long::for"]
    );
    assert_eq!(
        header(&["symbol", "a.rs:200"]),
        ["a.rs:180-220 of 1-250 | function long"]
    );
    // Not beyond the function, and once for lines that are close.
    assert_eq!(
        header(&["symbol", "a.rs:240,225,3"]),
        [
            "a.rs:205-250 of 1-250 | function long",
            "a.rs:1-23 of 1-250 | function long"
        ]
    );
    let (_, json) = run_json(&dir, &["symbol", "a.rs:200"]);
    assert_eq!(json["truncated"], false);
    let data = &json["data"];
    assert_eq!((&data["start"], &data["end"]), (&json!(180), &json!(220)));
    assert_eq!(data["symbol"]["end"], 250);

    // What the budget leaves out is not more than the part.
    let args = ["symbol", "a.rs:200", "--max-chars", "100"];
    let (_, json) = run_json(&dir, &args);
    let next = json["next"].as_array().unwrap();
    assert!(next.contains(&json!("220")), "{next:?}");
}

#[test]
fn a_line_without_a_function_leads_on() {
    let dir = project("lookup_lines_none");
    let (code, out, error) = run(&dir, &["symbol", "src/a.rs:2"]);
    assert_eq!((code, out.as_str()), (1, ""));
    assert_eq!(
        error,
        "error: no symbol in 'src/a.rs' holds line 2; what is near it: ard read src/a.rs:1-8\n"
    );
    let (code, json) = run_json(&dir, &["symbol", "src/a.rs:2"]);
    assert_eq!((code, &json["error"]["code"]), (1, &json!("not_found")));
    let (code, _, error) = run(&dir, &["symbol", "src/a.rs:9"]);
    assert_eq!(code, 1);
    assert_eq!(error, "error: no line 9 in 'src/a.rs', which has 8 lines\n");

    // The others are printed all the same.
    let args = ["symbol", "src/a.rs:6:1", "gone.rs:3:4", "src/b.rs:4"];
    let (code, out, error) = run(&dir, &args);
    assert_eq!(code, 2);
    assert!(out.contains("Reader::only") && out.contains("Writer::open"));
    assert!(
        error.starts_with("error: cannot read 'gone.rs': "),
        "{error}"
    );
    let (_, json) = run_json(&dir, &args);
    assert_eq!(json["data"]["symbols"][1]["name"], "gone.rs:3");

    for (args, expected) in [
        (&["symbol", "src/a.rs:4-6"][..], "'src/a.rs:4-6' is a range"),
        (&["symbol", "src/a.rs:4-"], "'src/a.rs:4-' is a range"),
        (
            &["symbol", "src/a.rs:4", "open"],
            "'open' is no line of a file",
        ),
        (&["symbol", "src/a.rs:4", "--line", "4"], "--line selects"),
    ] {
        let (code, _, error) = run(&dir, args);
        assert_eq!(code, 2, "{args:?}");
        assert!(error.contains(expected), "{error}");
    }
}

#[test]
fn names_with_numbers_behind_a_colon_stay_names() {
    let dir = directory("lookup_lines_names");
    write(
        &dir,
        &[
            ("a.json", "{\n  \"node:20\": {\"x\": 1},\n  \"y\": 2\n}\n"),
            ("notes.md", "# Notes\n\n## At 10:30\n\nText.\n"),
        ],
    );
    let (code, out, _) = run(&dir, &["symbol", "a.json", "node:20"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("a.json:2 | "), "{out}");
    let (code, out, _) = run(&dir, &["symbol", "At 10:30"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("notes.md:3-5 | section "), "{out}");
}
