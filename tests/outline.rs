//! `ard outline`, compared with files that were annotated by hand.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::{ard, directory, json_error, text};
use serde_json::{Value, json};

/// A sample, and what was written down while reading it: one line per symbol,
/// with first and last line, kind, qualified name, and indentation for depth.
fn samples() -> Vec<(PathBuf, String)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/samples");
    let mut samples = Vec::new();
    for file in fs::read_dir(dir).unwrap() {
        let path = file.unwrap().path();
        if let Some(name) = path.to_str().unwrap().strip_suffix(".expected") {
            samples.push((name.into(), fs::read_to_string(&path).unwrap()));
        }
    }
    samples.sort();
    samples
}

fn run(dir: &Path, args: &[&str]) -> Value {
    let output = ard(args).arg("--json").current_dir(dir).output().unwrap();
    assert_eq!(text(&output.stderr), "", "{args:?}");
    assert_eq!(output.status.code(), Some(0), "{args:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn stdout(dir: &Path, args: &[&str]) -> String {
    let output = ard(args).current_dir(dir).output().unwrap();
    assert_eq!(text(&output.stderr), "", "{args:?}");
    assert_eq!(output.status.code(), Some(0), "{args:?}");
    text(&output.stdout).to_owned()
}

fn outline_of(name: &str, source: impl AsRef<[u8]>) -> Value {
    let dir = directory(&format!("outline_{name}"));
    fs::write(dir.join(name), source).unwrap();
    run(&dir, &["outline", name])
}

/// Each symbol as `START-END kind name`, without indentation.
fn listed(json: &Value) -> Vec<String> {
    let symbols = json["data"]["symbols"].as_array().unwrap();
    let line = |symbol: &Value| {
        let [kind, name] = ["kind", "name"].map(|key| symbol[key].as_str().unwrap());
        format!("{}-{} {kind} {name}", symbol["start"], symbol["end"])
    };
    symbols.iter().map(line).collect()
}

#[test]
fn every_language_agrees_with_its_annotated_sample() {
    let samples = samples();
    assert_eq!(samples.len(), 14);
    for (path, expected) in samples {
        let file = path.to_str().unwrap();
        let json = run(Path::new("."), &["outline", file, "--max-chars", "1000000"]);
        let data = &json["data"];
        assert_eq!(data["partial"], false, "{file}");
        assert_eq!(json["truncated"], false, "{file}");
        let depths = data["symbols"].as_array().unwrap().iter();
        let depths = depths.map(|symbol| symbol["depth"].as_u64().unwrap());
        let found: String = listed(&json)
            .iter()
            .zip(depths)
            .map(|(line, depth)| "  ".repeat(depth as usize) + line + "\n")
            .collect();
        for (index, (found, expected)) in found.lines().zip(expected.lines()).enumerate() {
            assert_eq!(found, expected, "{file}, symbol {}", index + 1);
        }
        assert_eq!(found.lines().count(), expected.lines().count(), "{file}");
        let is_main = !file.ends_with("_file_scoped.cs") && !file.ends_with(".tsx");
        assert!(!is_main || data["total_lines"].as_u64() >= Some(500));
    }
}

#[test]
fn text_output_has_the_documented_form() {
    let dir = directory("outline_text");
    let source = "\
/// Reads files.
#[derive(Debug)]
pub struct Reader<'a> {
    path: &'a str,
}

impl<'a> Reader<'a> {
    // Not documentation.
    pub fn open(
        path: &'a str, // where
    ) -> Self {
        Self { path }
    }
}
";
    fs::write(dir.join("a.rs"), source).unwrap();
    assert_eq!(
        stdout(&dir, &["outline", "a.rs"]),
        "\
a.rs | rust | symbols 1-3 of 3 | 14 lines | utf-8 | not truncated
      1-5 | struct Reader | pub struct Reader<'a>
     7-14 | impl Reader | impl<'a> Reader<'a>
     9-13 |   method Reader::open | pub fn open( path: &'a str, ) -> Self
"
    );
    assert_eq!(
        run(&dir, &["outline", "a.rs", "--skip", "2"]),
        json!({
            "schema": 1,
            "ok": true,
            "command": "outline",
            "data": {
                "path": "a.rs",
                "language": "rust",
                "encoding": "utf-8",
                "encoding_guessed": false,
                "replacements": 0,
                "partial": false,
                "total_lines": 14,
                "total_symbols": 3,
                "skipped_symbols": 2,
                "remaining_symbols": 0,
                "symbols": [{
                    "kind": "method",
                    "name": "Reader::open",
                    "start": 9,
                    "end": 13,
                    "depth": 1,
                    "signature": "pub fn open( path: &'a str, ) -> Self",
                    "truncated_chars": 0,
                }],
            },
            "truncated": false,
            "next": null,
            "error": null,
        })
    );
}

/// Runs the suggested commands until there is none.
fn follow(dir: &Path, first: &[&str], mut visit: impl FnMut(&Value)) {
    let mut args: Vec<String> = first.iter().map(|arg| arg.to_string()).collect();
    for _ in 0..1000 {
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        let json = run(dir, &words);
        visit(&json);
        let Some(next) = json["next"].as_array() else {
            assert_eq!(json["truncated"], false);
            return;
        };
        assert_eq!(json["truncated"], true);
        assert_eq!(next[0], "ard");
        let next = next.iter().skip(1);
        args = next.map(|arg| arg.as_str().unwrap().to_owned()).collect();
    }
    panic!("the commands never end");
}

#[test]
fn the_suggested_commands_list_every_symbol_once() {
    let (sample, _) = samples().remove(0);
    let dir = directory("outline_continued");
    fs::copy(&sample, dir.join("a.c")).unwrap();
    let whole = listed(&run(&dir, &["outline", "a.c", "--max-chars", "1000000"]));
    let mut found = Vec::new();
    let first = [
        "outline",
        "a.c",
        "--max-chars",
        "500",
        "--max-line-len",
        "200",
    ];
    follow(&dir, &first, |json| found.extend(listed(json)));
    assert_eq!(found, whole);
}

#[test]
fn text_and_json_stop_at_the_same_symbol_within_the_budget() {
    let (sample, _) = samples().remove(0);
    let dir = directory("outline_budget");
    fs::copy(&sample, dir.join("a.c")).unwrap();
    for max_chars in ["1", "60", "300", "5000"] {
        for max_line_len in ["10", "40", "300"] {
            let args = [
                "outline",
                "a.c",
                "--max-chars",
                max_chars,
                "--max-line-len",
                max_line_len,
            ];
            let json = run(&dir, &args);
            let text = stdout(&dir, &args);
            let is_body = |line: &&str| {
                line.as_bytes()[..9]
                    .iter()
                    .all(|byte| b" 0123456789-".contains(byte))
            };
            let body: Vec<&str> = text.lines().skip(1).filter(is_body).collect();
            assert_eq!(body.len(), listed(&json).len(), "{args:?}");
            let chars: usize = body.iter().map(|line| line.chars().count() + 1).sum();
            assert!(
                max_chars == "1" || chars <= max_chars.parse().unwrap(),
                "{text}"
            );
            let next: Vec<&str> = json["next"]
                .as_array()
                .unwrap()
                .iter()
                .map(|arg| arg.as_str().unwrap())
                .collect();
            assert!(
                text.contains(&format!("\nnext: {}\n", next.join(" "))),
                "{text}"
            );
            let outside = text.chars().count() - chars;
            assert!(outside <= 500, "{outside}");
        }
    }
}

#[test]
fn a_cut_signature_can_be_read_in_full() {
    let dir = directory("outline_cut");
    let parameter = "a_parameter_with_a_long_name: usize, ".repeat(20);
    let source = format!("fn a() {{}}\nfn long({parameter}) {{}}\nfn b() {{}}\n");
    fs::write(dir.join("a.rs"), source).unwrap();
    let json = run(&dir, &["outline", "a.rs"]);
    let symbols = json["data"]["symbols"].as_array().unwrap();
    assert_eq!(symbols.len(), 3, "a cut line does not end the outline");
    let cut = symbols[1]["truncated_chars"].as_u64().unwrap() as usize;
    let shown = symbols[1]["signature"].as_str().unwrap().len();
    assert_eq!(cut + shown, format!("fn long({parameter})").len());
    assert_eq!(json["truncated"], true);
    assert_eq!(
        json["next"],
        json!(["ard", "read", "a.rs", "-s", "2", "-e", "2"])
    );
}

#[test]
fn syntax_errors_leave_the_other_symbols() {
    let cases = [
        ("a.rs", "fn a() {}\nfn b( {\nfn c() {}\n", "1-1 function a"),
        (
            "a.py",
            "def a():\n    pass\n\nclass (:\n\ndef c():\n    pass\n",
            "1-2 function a",
        ),
        ("a.ts", "class A { m() {} }\nfunction ( {\n", "1-1 class A"),
        (
            "a.go",
            "package a\nfunc a() {}\nfunc b( {\n",
            "2-2 function a",
        ),
        (
            "a.c",
            "int a(void) { return 1; }\nint b( {\n",
            "1-1 function a",
        ),
        (
            "a.java",
            "class A { void m() {} }\nclass {\n",
            "1-1 class A",
        ),
        ("a.rb", "def a\nend\ndef (\n", "1-2 function a"),
        ("a.kt", "fun a() {}\nfun b( {\n", "1-1 function a"),
        ("a.swift", "func a() {}\nfunc b( {\n", "1-1 function a"),
    ];
    for (name, source, expected) in cases {
        let json = outline_of(name, source);
        assert_eq!(json["data"]["partial"], true, "{name}");
        assert_eq!(listed(&json)[0], expected, "{name}");
    }
    let dir = directory("outline_partial");
    fs::write(dir.join("a.rs"), "fn a() {}\nfn (").unwrap();
    assert!(stdout(&dir, &["outline", "a.rs"]).contains("| partial: syntax errors |"));
}

#[test]
fn damaged_files_keep_most_of_their_symbols() {
    for (path, expected) in samples() {
        let source = fs::read_to_string(&path).unwrap();
        let name = path.file_name().unwrap().to_str().unwrap();
        let dir = directory(&format!("outline_damaged_{name}"));
        let half = source.floor_char_boundary(source.len() / 2);
        let bracket = half + source[half..].find(')').unwrap();
        let unclosed = source[..bracket].to_owned() + &source[bracket + 1..];
        // Text that starts inside of a string would be read inside out.
        let line = half + source[half..].find('\n').unwrap();
        for damaged in [&source[..half], &source[line..], &unclosed] {
            fs::write(dir.join(name), damaged).unwrap();
            let json = run(&dir, &["outline", name]);
            let found = json["data"]["total_symbols"].as_u64().unwrap() as usize;
            assert!(5 * found > expected.lines().count(), "{name}: {found}");
        }
    }
}

#[test]
fn files_it_cannot_outline_are_refused_with_the_right_code() {
    let dir = directory("outline_refused");
    let large = " ".repeat(10 * 1024 * 1024 + 1);
    fs::write(dir.join("large.rs"), large).unwrap();
    fs::write(dir.join("notes.txt"), "text").unwrap();
    fs::write(dir.join("Makefile"), "all:\n").unwrap();
    fs::write(dir.join("a.rs"), "fn a() {}\0").unwrap();
    fs::write(dir.join("b.rs"), "fn a() {}").unwrap();
    let cases: [(&[&str], &str, &str); 8] = [
        (&["notes.txt"], "unsupported_language", "ard read notes.txt"),
        (&["Makefile"], "unsupported_language", "ard read Makefile"),
        (&["large.rs"], "io", "10 MB"),
        (&["a.rs"], "binary", "binary"),
        (&["missing.rs"], "io", "cannot read"),
        (&["."], "io", "directory"),
        (&["b.rs", "--skip", "1"], "usage", "1 symbol"),
        (&["b.rs", "--skip", "x"], "usage", "--skip"),
    ];
    for (args, code, expected) in cases {
        let args = [&["outline", "--json"], args].concat();
        let output = ard(&args).current_dir(&dir).output().unwrap();
        let json = json_error(&output, code);
        assert_eq!(json["command"], "outline");
        let message = json["error"]["message"].as_str().unwrap();
        assert!(message.contains(expected), "{message}");
    }
}

#[test]
fn encodings_and_line_breaks_give_the_same_lines_as_read() {
    let source = "# 日本語\r\ndef 挨拶():\r\n    return 'こんにちは'\r\n\r\nX = 1\r\n";
    let utf16: Vec<u8> = std::iter::once('\u{FEFF}')
        .chain(source.chars())
        .flat_map(|c| (c as u16).to_le_bytes())
        .collect();
    let (shift_jis, ..) = encoding_rs::SHIFT_JIS.encode(source);
    let with_mark = format!("\u{FEFF}{source}");
    let cases: [(&[u8], &str); 4] = [
        (source.as_bytes(), "utf-8"),
        (with_mark.as_bytes(), "utf-8-bom"),
        (&utf16, "utf-16le"),
        (&shift_jis, "shift_jis"),
    ];
    for (bytes, encoding) in cases {
        let json = outline_of("a.py", bytes);
        assert_eq!(json["data"]["encoding"], encoding);
        assert_eq!(listed(&json), ["1-3 function 挨拶", "5-5 variable X"]);
        assert_eq!(json["data"]["total_lines"], 5);
    }
    let broken = outline_of("a.rs", b"// caf\xC3\xA9 \xC3\xA9\xC3\xA9 \xFF\nfn a() {}\n");
    assert_eq!(broken["data"]["replacements"], 1);
    assert_eq!(listed(&broken), ["2-2 function a"]);
    assert_eq!(outline_of("empty.go", "")["data"]["symbols"], json!([]));
}

#[test]
fn a_header_is_read_as_the_language_it_is_in() {
    let c = outline_of("a.h", "/* a class of its own */\nint open(void);\n");
    assert_eq!(c["data"]["language"], "c");
    let cpp = outline_of("a.h", "namespace io {\nclass Reader { void open(); };\n}\n");
    assert_eq!(cpp["data"]["language"], "cpp");
    assert_eq!(listed(&cpp)[2], "2-2 method io::Reader::open");
}

#[test]
fn a_property_is_listed_unless_it_only_stores_a_short_value() {
    let kotlin = "\
class A {
    val a = 1
    val b: Int get() = 1
    var c = 1
        private set
    var d = 1 // Its setter is code.

        // And stands alone.
        private set(value) { field = value }
    val e by lazy { 1 }
    val f: () -> Unit = {}
    val g = compute(
        1,
    )
    val h = object : B { val i get() = 1 }
        // Not the getter of i.
        get() = field
}
interface B { val a: Int }
object C {
    val a = 1
    var b = 1
}
";
    assert_eq!(
        listed(&outline_of("a.kt", kotlin)),
        [
            "1-18 class A",
            "3-3 property A::b",
            "6-9 property A::d",
            "10-10 property A::e",
            "12-14 property A::g",
            "15-17 property A::h",
            "15-15 property A::h::i",
            "19-19 interface B",
            "19-19 property B::a",
            "20-23 object C",
            "21-21 const C::a",
        ]
    );
    let swift = "\
struct A: View {
    @State private var a = 0
    let b: () -> Void = {}
    var c = 0 { didSet { save() } }
    @Environment(\\.dismiss)
    private var d
    let e = Font.system(
        size: 1
    )
    static let f = 1
    static var g = 1
    var body: some View { Text(\"\") }
}
";
    assert_eq!(
        listed(&outline_of("a.swift", swift)),
        [
            "1-13 struct A",
            "4-4 property A::c",
            "7-9 property A::e",
            "10-10 const A::f",
            "12-12 property A::body",
        ]
    );
}

#[test]
fn deep_nesting_is_no_problem() {
    let count = 20_000;
    let source = "mod a {".repeat(count) + &"}".repeat(count);
    let json = outline_of("deep.rs", source);
    assert_eq!(json["data"]["total_symbols"], count);
    let source = format!("x = {}{}\n", "[".repeat(count), "]".repeat(count));
    assert_eq!(listed(&outline_of("deep.py", source)), ["1-1 variable x"]);
}

#[test]
fn a_truncated_read_points_to_the_outline_of_supported_files() {
    let dir = directory("outline_hint");
    let source = "fn a() {}\n".repeat(50);
    let hint = |name: &str, args: &[&str]| {
        fs::write(dir.join(name), &source).unwrap();
        let text = stdout(
            &dir,
            &[&["read", name, "--max-chars", "100"], args].concat(),
        );
        let hint = text.lines().find(|line| line.starts_with("outline: "));
        hint.map(str::to_owned)
    };
    assert_eq!(hint("a.rs", &[]).unwrap(), "outline: ard outline a.rs");
    let quoted = if cfg!(windows) {
        "\"a b.rs\""
    } else {
        "'a b.rs'"
    };
    assert_eq!(
        hint("a b.rs", &[]).unwrap(),
        format!("outline: ard outline {quoted}")
    );
    assert_eq!(hint("a.txt", &[]), None);
    assert_eq!(hint("a.rs", &["-n", "2"]), None, "nothing is left out");
}
