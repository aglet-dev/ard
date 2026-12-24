//! `ard symbol`: the lines it prints, and how it chooses among names.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use ard::config::{Config, OnInvalid, Overrides};
use common::{ard, directory, text};
use serde_json::{Value, json};

fn samples() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/samples");
    let files = fs::read_dir(dir).unwrap().map(|file| file.unwrap().path());
    files
        .filter(|path| path.extension().is_some_and(|name| name != "expected"))
        .collect()
}

/// Exit code and JSON of `ard symbol`.
fn run(dir: &Path, args: &[&str]) -> (i32, Value) {
    let output = ard(args).arg("--json").current_dir(dir).output().unwrap();
    assert_eq!(text(&output.stderr), "", "{args:?}");
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["schema"], 1);
    assert_eq!(json["ok"], output.status.success());
    (output.status.code().unwrap(), json)
}

fn lines_of(json: &Value) -> Vec<String> {
    let lines = json["data"]["lines"].as_array().unwrap().iter();
    lines
        .map(|line| line["text"].as_str().unwrap().to_owned())
        .collect()
}

const READERS: &str = "\
struct Reader;
struct Writer;

impl Reader {
    /// Opens it for reading.
    fn open() {
        read()
    }
}

impl Writer {
    fn open() {
        write()
    }

    fn close() {}
}

fn open() {}
";

fn readers(name: &str) -> PathBuf {
    let dir = directory(name);
    fs::write(dir.join("a.rs"), READERS).unwrap();
    dir
}

#[test]
fn every_symbol_of_every_sample_is_exactly_its_lines() {
    let limits = Overrides {
        max_chars: 1_000_000.try_into().ok(),
        max_line_len: 100_000.try_into().ok(),
        max_matches: None,
        no_line_numbers: false,
        raw: false,
    };
    let config = Config::resolve(&limits, OnInvalid::Reject, |_| None).unwrap();
    // Each symbol parses its file again, so the files share the work.
    let checked: usize = std::thread::scope(|scope| {
        let check = |path: PathBuf| scope.spawn(|| check_every_symbol(path, &config));
        let threads: Vec<_> = samples().into_iter().map(check).collect();
        threads.into_iter().map(|one| one.join().unwrap()).sum()
    });
    assert!(checked > 1000, "{checked}");
}

/// Returns how many there are.
fn check_every_symbol(path: PathBuf, config: &Config) -> usize {
    let source = fs::read_to_string(&path).unwrap();
    let source: Vec<&str> = source.lines().collect();
    let symbols = ard::syntax::parse(&path).unwrap().symbols;
    for symbol in &symbols {
        // Among several of that name, the last line selects it: they may share
        // the first one, but do not end inside each other.
        let same = symbols.iter().filter(|other| other.name == symbol.name);
        let line = (same.count() > 1).then_some(symbol.end);
        let name = format!("::{}", symbol.name);
        let found = ard::symbol::symbol(&path, &name, line, config);
        let found = found.unwrap_or_else(|error| panic!("{name}: {error:?}"));
        let json = found.to_envelope(&path, &Overrides::default()).to_json();
        let json: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(json["truncated"], false);
        let position = &json["data"]["symbol"];
        assert_eq!(position["name"], symbol.name);
        assert_eq!(position["start"], symbol.start, "{name}");
        let expected = &source[symbol.start - 1..symbol.end];
        assert_eq!(lines_of(&json), expected, "{name}");
    }
    symbols.len()
}

#[test]
fn a_symbol_over_the_budget_is_continued_to_its_last_line() {
    let dir = directory("symbol_continued");
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/samples/sample.py");
    fs::copy(&sample, dir.join("a.py")).unwrap();
    let source = fs::read_to_string(&sample).unwrap();
    let symbols = ard::syntax::parse(&sample).unwrap().symbols;
    let longest = symbols
        .iter()
        .max_by_key(|symbol| symbol.end - symbol.start)
        .unwrap();
    let expected: Vec<&str> = source.lines().collect();
    let expected = &expected[longest.start - 1..longest.end];

    let mut args: Vec<String> = ["symbol", "a.py", &longest.name, "--max-chars", "700"]
        .map(str::to_owned)
        .into();
    let mut found = Vec::new();
    let mut calls = 0;
    loop {
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        let (code, json) = run(&dir, &words);
        assert_eq!(code, 0);
        found.extend(lines_of(&json));
        calls += 1;
        let Some(next) = json["next"].as_array() else {
            break;
        };
        let next = next.iter().skip(1);
        args = next.map(|arg| arg.as_str().unwrap().to_owned()).collect();
    }
    assert!(calls > 2, "{calls}");
    assert_eq!(found, expected);
}

#[test]
fn text_output_has_the_documented_form() {
    let dir = readers("symbol_text");
    let output = |args: &[&str]| {
        let output = ard(args).current_dir(&dir).output().unwrap();
        assert_eq!(output.status.code(), Some(0));
        text(&output.stdout).to_owned()
    };
    assert_eq!(
        output(&["symbol", "a.rs", "Reader::open"]),
        "\
a.rs:5-8 | method Reader::open
5\t    /// Opens it for reading.
6\t    fn open() {
7\t        read()
8\t    }
"
    );
    assert_eq!(
        output(&["symbol", "a.rs", "Reader.open", "--max-chars", "55"]),
        "\
a.rs:5-6 of 5-8 | method Reader::open | truncated
5\t    /// Opens it for reading.
6\t    fn open() {
next: ard read a.rs -s 7 -e 8 --max-chars 55
"
    );
}

#[test]
fn a_symbol_can_be_printed_without_line_numbers() {
    let dir = readers("symbol_plain");
    let args = ["symbol", "a.rs", "Reader.open", "-N", "--max-chars", "50"];
    let output = ard(&args).current_dir(&dir).output().unwrap();
    assert_eq!(
        text(&output.stdout),
        "\
a.rs:5-6 of 5-8 | method Reader::open | truncated
    /// Opens it for reading.
    fn open() {
--
next: ard read a.rs -s 7 -e 8 --max-chars 50 -N
"
    );
}

#[test]
fn json_output_has_the_fields_of_read_and_the_symbol() {
    let dir = readers("symbol_json");
    let (code, json) = run(&dir, &["symbol", "a.rs", "close"]);
    assert_eq!(code, 0);
    assert_eq!(
        json,
        json!({
            "schema": 1,
            "ok": true,
            "command": "symbol",
            "data": {
                "language": "rust",
                "partial": false,
                "unparsed": [],
                "more_unparsed": 0,
                "symbol": { "kind": "method", "name": "Writer::close", "start": 16, "end": 16 },
                "declarations": [],
                "path": "a.rs",
                "encoding": "utf-8",
                "encoding_guessed": false,
                "replacements": 0,
                "start": 16,
                "end": 16,
                "col": 1,
                "total_lines": 19,
                "remaining_lines": 3,
                "lines": [{ "n": 16, "text": "    fn close() {}", "truncated_chars": 0 }],
            },
            "truncated": false,
            "next": null,
            "error": null,
        })
    );
}

#[test]
fn several_matches_are_listed_and_can_be_selected() {
    let dir = readers("symbol_ambiguous");
    let (code, json) = run(&dir, &["symbol", "a.rs", "open"]);
    assert_eq!(code, 3);
    assert_eq!(json["error"]["code"], "ambiguous");
    assert_eq!(json["data"]["suggestions"], json!([]));
    let candidates = json["data"]["candidates"].as_array().unwrap();
    let names: Vec<&str> = candidates
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Reader::open", "Writer::open", "open"]);
    for candidate in candidates {
        // By line, and by a name that nothing else has.
        let name = format!("::{}", candidate["name"].as_str().unwrap());
        for line in ["start", "end"] {
            let line = candidate[line].to_string();
            let (code, by_line) = run(&dir, &["symbol", "a.rs", "open", "--line", &line]);
            assert_eq!(code, 0);
            assert_eq!(by_line["data"]["symbol"]["name"], candidate["name"]);
            assert_eq!(by_line, run(&dir, &["symbol", "a.rs", &name]).1);
        }
    }
    let output = ard(&["symbol", "a.rs", "open"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(text(&output.stdout), "");
    assert_eq!(
        text(&output.stderr),
        "\
error: 'open' is the name of 3 symbols in 'a.rs'
5-8\t  method Reader::open | fn open()
12-14\t  method Writer::open | fn open()
19\tfunction open | fn open()
select one: ard symbol a.rs open --line 5
"
    );
}

#[test]
fn candidates_stay_within_the_budget() {
    let dir = directory("symbol_many");
    let source = "class A { void m(int a) {} }\n".repeat(1000);
    fs::write(dir.join("a.java"), source).unwrap();
    let (code, json) = run(&dir, &["symbol", "a.java", "m", "--max-chars", "500"]);
    assert_eq!(code, 3);
    assert_eq!(json["truncated"], true);
    assert_eq!(json["next"], json!(["ard", "outline", "a.java"]));
    assert!(json["data"]["candidates"].as_array().unwrap().len() < 20);
    let output = ard(&["symbol", "a.java", "m", "--max-chars", "500"]);
    let output = { output }.current_dir(&dir).output().unwrap();
    let text = text(&output.stderr);
    assert!(
        text.contains(" more | all symbols: ard outline a.java\n"),
        "{text}"
    );
    assert!(text.len() < 1000, "{text}");
}

#[test]
fn an_unknown_name_gets_up_to_five_similar_ones() {
    let dir = readers("symbol_unknown");
    let (code, json) = run(&dir, &["symbol", "a.rs", "opne"]);
    assert_eq!(code, 1);
    assert_eq!(json["error"]["code"], "not_found");
    let similar = json!(["Reader::open", "Writer::open", "open"]);
    assert_eq!(json["data"]["suggestions"], similar);
    // The right name in the wrong place.
    let (code, json) = run(&dir, &["symbol", "a.rs", "Closer::open"]);
    assert_eq!((code, &json["data"]["suggestions"]), (1, &similar));

    let source: String = (0..9).map(|i| format!("fn parse_{i}() {{}}\n")).collect();
    fs::write(dir.join("b.rs"), source).unwrap();
    let (_, json) = run(&dir, &["symbol", "b.rs", "parse"]);
    assert_eq!(json["data"]["suggestions"].as_array().unwrap().len(), 5);
    let (code, json) = run(&dir, &["symbol", "b.rs", "unrelated"]);
    assert_eq!((code, &json["data"]["suggestions"]), (1, &json!([])));

    let output = ard(&["symbol", "a.rs", "opne"]).current_dir(&dir).output();
    assert_eq!(
        text(&output.unwrap().stderr),
        "error: no symbol 'opne' in 'a.rs'\n\
         similar: Reader::open, Writer::open, open\n\
         all symbols: ard outline a.rs\n"
    );
}

#[test]
fn a_line_outside_the_symbols_selects_none() {
    let dir = readers("symbol_line");
    let (code, json) = run(&dir, &["symbol", "a.rs", "open", "--line", "10"]);
    assert_eq!(code, 1);
    assert_eq!(json["error"]["code"], "not_found");
    assert_eq!(json["data"]["candidates"].as_array().unwrap().len(), 3);
    let output = ard(&["symbol", "a.rs", "open", "--line", "0"]).output();
    assert_eq!(output.unwrap().status.code(), Some(2));
}

#[test]
fn a_type_is_not_ambiguous_because_of_its_parts() {
    let dir = directory("symbol_parts");
    let cases = [
        // A constructor, an impl block, and what C declares twice.
        (
            "a.java",
            "class A {\n  A() {}\n  A(int a) {}\n}\n",
            "A",
            "class",
        ),
        (
            "a.rs",
            "impl A {}\nstruct A;\nimpl B for A {}\n",
            "A",
            "struct",
        ),
        (
            "a.c",
            "typedef struct a a;\nstruct a {\n  int b;\n};\n",
            "a",
            "struct",
        ),
        ("b.c", "typedef struct a {\n  int b;\n} a;\n", "a", "type"),
        ("c.c", "extern int a;\nint a = 1;\n", "a", "variable"),
    ];
    for (file, source, name, kind) in cases {
        fs::write(dir.join(file), source).unwrap();
        let (code, json) = run(&dir, &["symbol", file, name]);
        assert_eq!(code, 0, "{file}: {json}");
        assert_eq!(json["data"]["symbol"]["kind"], kind, "{file}");
    }
    let (code, json) = run(&dir, &["symbol", "a.java", "A::A"]);
    assert_eq!(code, 3, "constructors are overloaded: {json}");
    let (code, json) = run(&dir, &["symbol", "a.java", "A", "--line", "3"]);
    assert_eq!(
        (code, &json["data"]["symbol"]["kind"]),
        (0, &json!("constructor"))
    );
}

#[test]
fn a_definition_wins_over_its_declarations_and_names_them() {
    let dir = directory("symbol_declared");
    let c = "static int f(int a);\nint g(void);\n\nstatic int f(int a) {\n  return a;\n}\n";
    fs::write(dir.join("a.c"), c).unwrap();
    let ts =
        "function f(a: string): void;\nfunction f(a: number): void;\nfunction f(a: any) {\n}\n";
    fs::write(dir.join("a.ts"), ts).unwrap();
    let (code, json) = run(&dir, &["symbol", "a.c", "f"]);
    assert_eq!((code, &json["data"]["symbol"]["start"]), (0, &json!(4)));
    assert_eq!(
        json["data"]["declarations"],
        json!([{ "start": 1, "end": 1 }])
    );
    assert_eq!(run(&dir, &["symbol", "a.c", "g"]).0, 0);
    let by_line = run(&dir, &["symbol", "a.c", "f", "--line", "1"]).1;
    assert_eq!(by_line["data"]["symbol"]["end"], 1);
    let output = ard(&["symbol", "a.ts", "f"]).current_dir(&dir).output();
    let output = output.unwrap();
    let text = text(&output.stdout);
    assert!(text.ends_with("\nalso declared at: 1-1, 2-2\n"), "{text}");
}

#[test]
fn a_swift_type_wins_over_its_extensions() {
    let dir = directory("symbol_extension");
    let source = "\
struct Tide {
    init() {}
}

extension Tide: Equatable {
    func f() {}
}

extension View {
    func a() {}
}

extension View {
    func b() {}
}
";
    fs::write(dir.join("a.swift"), source).unwrap();
    let (code, json) = run(&dir, &["symbol", "a.swift", "Tide"]);
    assert_eq!(
        (code, &json["data"]["symbol"]["kind"]),
        (0, &json!("struct"))
    );
    let (code, json) = run(&dir, &["symbol", "a.swift", "Tide", "--line", "6"]);
    let kind = &json["data"]["symbol"]["kind"];
    assert_eq!((code, kind), (0, &json!("extension")));
    let (code, json) = run(&dir, &["symbol", "a.swift", "View"]);
    assert_eq!(code, 3, "the file has two of them: {json}");
}

#[test]
fn names_can_be_written_as_the_language_does() {
    let dir = directory("symbol_names");
    let ruby =
        "module M\n  class A\n    def ==(other)\n      1\n    end\n    def b?; end\n  end\nend\n";
    fs::write(dir.join("a.rb"), ruby).unwrap();
    let cpp = "namespace n {\nstruct A {\n  bool operator==(A b);\n  ~A();\n};\n}\n";
    fs::write(dir.join("a.cpp"), cpp).unwrap();
    let kotlin = "\
class A {
    constructor(x: Int)
    companion object {
        fun of() = A(1)
    }
}
fun Map.Entry<K, V>?.show() {}
fun `with spaces`() {}
";
    fs::write(dir.join("a.kt"), kotlin).unwrap();
    let swift = "\
extension Array.Index {
    init?(a: Int) {}
}
extension [Int] {
    static func < (a: Self, b: Self) -> Bool { true }
    func `default`() {}
}
";
    fs::write(dir.join("a.swift"), swift).unwrap();
    for (file, name, expected) in [
        ("a.rb", "A#b?", "M::A::b?"),
        ("a.rb", "M::A.==", "M::A::=="),
        ("a.rb", "::M", "M"),
        ("a.cpp", "A::operator==", "n::A::operator=="),
        ("a.cpp", "n.A", "n::A"),
        ("a.cpp", "~A", "n::A::~A"),
        ("a.kt", "A.Companion.of", "A::Companion::of"),
        ("a.kt", "A.constructor", "A::constructor"),
        ("a.kt", "Map.Entry.show", "Map::Entry::show"),
        ("a.kt", "with spaces", "with spaces"),
        ("a.swift", "Array.Index", "Array::Index"),
        ("a.swift", "Array.Index.init", "Array::Index::init"),
        ("a.swift", "[Int].<", "[Int]::<"),
        ("a.swift", "default", "[Int]::default"),
    ] {
        let (code, json) = run(&dir, &["symbol", file, name]);
        assert_eq!(code, 0, "{name}: {json}");
        assert_eq!(json["data"]["symbol"]["name"], expected);
    }
    for name in ["", "::", "A::", "lass"] {
        assert_eq!(run(&dir, &["symbol", "a.rb", name]).0, 1, "{name}");
    }
}

#[test]
fn parts_of_long_functions_are_found_if_no_symbol_has_the_name() {
    let dir = directory("symbol_blocks");
    let lines = "    call()\n".repeat(60);
    let part = |name: &str| format!("  {name} {{\n{lines}  }}\n");
    let (top, body, end) = (part("TopBar"), part("Body"), part("Body"));
    let source = format!("fun Screen() {{\n{top}{body}{end}}}\nfun TopBar() {{}}\n");
    fs::write(dir.join("a.kt"), source).unwrap();
    let (code, json) = run(&dir, &["symbol", "a.kt", "TopBar"]);
    assert_eq!(
        (code, &json["data"]["symbol"]["kind"]),
        (0, &json!("function"))
    );
    for args in [&["Screen::TopBar"][..], &["TopBar", "--line", "9"]] {
        let (code, json) = run(&dir, &[&["symbol", "a.kt"], args].concat());
        let block = json!({"kind": "block", "name": "Screen::TopBar", "start": 2, "end": 63});
        assert_eq!((code, &json["data"]["symbol"]), (0, &block), "{args:?}");
    }
    let (code, json) = run(&dir, &["symbol", "a.kt", "Body"]);
    assert_eq!(code, 3);
    assert_eq!(json["data"]["candidates"][1]["start"], 126);
    let (code, json) = run(&dir, &["symbol", "a.kt", "Body", "--line", "130"]);
    assert_eq!((code, &json["data"]["start"]), (0, &json!(126)));
}

#[test]
fn files_it_cannot_search_give_the_errors_of_outline() {
    let dir = directory("symbol_refused");
    fs::write(dir.join("a.txt"), "open").unwrap();
    for (file, code) in [("a.txt", "unsupported_language"), ("a.rs", "io")] {
        let (exit, json) = run(&dir, &["symbol", file, "open"]);
        assert_eq!(exit, 2);
        assert_eq!(json["error"]["code"], code);
        assert_eq!(json["command"], "symbol");
        assert!(json["data"].is_null());
    }
    fs::write(dir.join("b.rs"), "fn open() {}\nfn (").unwrap();
    let (_, json) = run(&dir, &["symbol", "b.rs", "open"]);
    assert_eq!(json["data"]["partial"], true);
    let (_, json) = run(&dir, &["symbol", "b.rs", "close"]);
    let message = json["error"]["message"].as_str().unwrap();
    assert!(message.contains("line 2 could not be parsed"), "{message}");
}
