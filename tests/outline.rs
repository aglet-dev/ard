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
                "unparsed": [],
                "more_unparsed": 0,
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
            let next = json["next"].as_array().map(|next| {
                let args = next.iter().skip(1);
                args.map(|arg| arg.as_str().unwrap().to_owned()).collect()
            });
            assert_eq!(command_after(&text, "next"), next);
            assert_eq!(next.is_some(), json["data"]["remaining_symbols"] != 0);
            let outside = text.chars().count() - chars;
            assert!(outside <= 500, "{outside}");
        }
    }
}

/// The command behind a label in text output.
fn command_after(text: &str, label: &str) -> Option<Vec<String>> {
    let mut lines = text.lines();
    let command = lines.find_map(|line| line.strip_prefix(&format!("{label}: ard ")))?;
    Some(command.split(' ').map(str::to_owned).collect())
}

#[test]
fn a_cut_signature_is_completed_without_reading_the_function() {
    let dir = directory("outline_cut");
    let parameters = "    a_parameter_with_a_long_name: (String) -> Unit,\n".repeat(8);
    let body = "    println()\n".repeat(50);
    let long =
        |name: &str| format!("/** Doc. */\n@Composable\nfun {name}(\n{parameters}) {{\n{body}}}\n");
    let source = format!("fun a() {{}}\n{}{}fun b() {{}}\n", long("one"), long("two"));
    fs::write(dir.join("a.kt"), source).unwrap();

    let text = stdout(&dir, &["outline", "a.kt"]);
    let header = "a.kt | kotlin | symbols 1-4 of 4 | 128 lines | utf-8 | 2 signatures cut\n";
    assert!(text.starts_with(header), "{text}");
    let hints = "\nfull signature: ard read a.kt -s 4 -e 13\nother cut signatures: lines 67-76\n";
    assert!(text.ends_with(hints), "{text}");
    assert_eq!(
        command_after(&text, "next"),
        None,
        "the outline is complete"
    );

    let json = run(&dir, &["outline", "a.kt"]);
    assert_eq!(
        [&json["truncated"], &json["next"]],
        [&json!(false), &Value::Null]
    );
    let symbols = json["data"]["symbols"].as_array().unwrap();
    assert_eq!(symbols[0].get("signature_lines"), None);
    assert_eq!(
        symbols[1]["signature_lines"],
        json!({"start": 4, "end": 13})
    );
    assert_eq!(
        symbols[2]["signature_lines"],
        json!({"start": 67, "end": 76})
    );
    assert!(symbols[1]["truncated_chars"].as_u64() > Some(0));

    // Symbols that are left come first, and limits are repeated.
    let text = stdout(&dir, &["outline", "a.kt", "--max-chars", "500"]);
    assert!(text.contains(" symbols 1-2 of 4 "), "{text}");
    assert!(
        text.lines().next().unwrap().ends_with("| truncated"),
        "{text}"
    );
    let hints = "
next: ard outline a.kt --skip 2 --max-chars 500
full signature: ard read a.kt -s 4 -e 13 --max-chars 500
";
    assert!(text.ends_with(hints), "{text}");
    let text = stdout(&dir, &["outline", "a.kt", "--skip", "2"]);
    assert!(
        text.ends_with("\nfull signature: ard read a.kt -s 67 -e 76\n"),
        "{text}"
    );
}

#[test]
fn a_cut_signature_on_one_line_is_completed_up_to_its_end() {
    let dir = directory("outline_cut_line");
    let parameters = "a_parameter_with_a_long_name: usize, ".repeat(20);
    let signature = format!("fn long({parameters})");
    let source = format!(
        "fn a() {{}}\n{signature} {{ {} }}\n",
        "call(); ".repeat(5000)
    );
    fs::write(dir.join("a.rs"), source).unwrap();
    let text = stdout(&dir, &["outline", "a.rs"]);
    let command = command_after(&text, "full signature").unwrap();
    let width = signature.len().to_string();
    let expected = [
        "read",
        "a.rs",
        "-s",
        "2",
        "-e",
        "2",
        "--max-line-len",
        &width,
    ];
    assert_eq!(command, expected);
    let read = stdout(&dir, &expected);
    assert!(
        read.contains(&format!("| {signature}... [truncated ")),
        "{read}"
    );

    // The value of a constant is data, which nobody has to complete.
    let source = format!("const A: &str = \"{}\";\n", "x".repeat(5000));
    fs::write(dir.join("b.rs"), source).unwrap();
    let text = stdout(&dir, &["outline", "b.rs"]);
    assert!(text.contains("... [truncated "), "{text}");
    assert_eq!(command_after(&text, "full signature"), None);
}

/// Lines `CALL(1)` and so on, that fill a function.
fn calls(count: usize) -> String {
    (0..count).map(|n| format!("call({n});\n")).collect()
}

/// The lines of text output that show parts of functions.
fn blocks(name: &str, source: &str) -> Vec<String> {
    let dir = directory(&format!("outline_blocks_{name}"));
    fs::write(dir.join(name), source).unwrap();
    let text = stdout(&dir, &["outline", name, "--max-chars", "100000"]);
    let blocks = text.lines().filter(|line| line.contains("block | "));
    blocks.map(|line| line.trim_start().to_owned()).collect()
}

const COMPOSE: &str = "\
@Composable
fun Screen(state: State) {
    val list = rememberLazyListState()
    LaunchedEffect(state.id) {
        LINES_12
    }
    fun send(text: String) {
        LINES_12
    }
    Scaffold(
        topBar = {
            LINES_12
        },
    ) { padding ->
        LazyColumn(state = list) {
            items(state.messages) { message ->
                LINES_12
            }
            LINES_50
        }
    }
    if (state.isOpen) {
        LINES_12
    } else if (state.isNew) {
        LINES_12
    } else {
        LINES_12
    }
}
";

fn filled(source: &str) -> String {
    let source = source.replace("LINES_12", calls(12).trim_end());
    source.replace("LINES_50", calls(50).trim_end())
}

#[test]
fn a_long_function_is_listed_with_its_parts() {
    let source = filled(COMPOSE);
    assert_eq!(
        blocks("a.kt", &source),
        [
            "4-17 |   block | LaunchedEffect(state.id)",
            "32-114 |   block | Scaffold",
            "33-46 |     block | topBar",
            "48-113 |     block | LazyColumn(state = list)",
            "49-62 |       block | items(state.messages)",
            "115-128 |   block | if (state.isOpen)",
            "128-141 |   block | else if (state.isNew)",
            "141-154 |   block | else",
        ]
    );
    let json = outline_of("b.kt", &source);
    let symbols = json["data"]["symbols"].as_array().unwrap();
    assert_eq!(json["data"]["total_symbols"], 10);
    // The local function is in between, as the symbol that it is.
    assert_eq!(listed(&json)[2], "18-31 function Screen::send");
    assert_eq!(
        symbols[5],
        json!({
            "kind": "block",
            "name": "Screen::LazyColumn",
            "start": 48,
            "end": 113,
            "depth": 2,
            "signature": "LazyColumn(state = list)",
            "truncated_chars": 0,
        })
    );
    // Below 100 lines, nothing changes.
    let short = source
        .replacen(&calls(50), "", 1)
        .replacen(&calls(12), "", 1);
    assert!(short.lines().count() < 100);
    assert_eq!(blocks("c.kt", &short), [""; 0]);
}

#[test]
fn a_symbol_inside_of_a_part_is_indented_below_it() {
    let source = "
function f() {
  useEffect(() => {
    const send = (text) => {
      LINES_12
    };
    LINES_50
    LINES_50
  }, []);
}
";
    let json = outline_of("a.jsx", filled(source));
    let depths = json["data"]["symbols"].as_array().unwrap().iter();
    let depths: Vec<_> = depths
        .map(|symbol| symbol["depth"].as_u64().unwrap())
        .collect();
    assert_eq!(
        listed(&json),
        [
            "2-119 function f",
            "3-118 block f::useEffect",
            "4-17 function f::send"
        ]
    );
    assert_eq!(depths, [0, 1, 2]);
}

#[test]
fn every_language_has_parts_of_functions() {
    let swift = "
struct A: View {
    var body: some View {
        VStack {
            LINES_50
        }
        .padding()
        .sheet(isPresented: $isOpen) {
            LINES_50
        }
    }
}
";
    let swift = blocks("a.swift", &filled(swift));
    let expected = [
        "4-55 |     block | VStack",
        "57-108 |     block | .sheet(isPresented: $isOpen)",
    ];
    assert_eq!(swift, expected);

    let braces = "if (a) {\nLINES_50\n} else if (b) {\nLINES_50\n} else {\nLINES_50\n}\n}\n";
    let bare = braces.replace("(a)", "a").replace("(b)", "b");
    let labels = ["if (a)", "else if (b)", "else"];
    let bare_labels = ["if a", "else if b", "else"];
    let cases = [
        ("a.js", "function f() {\n", braces, labels),
        ("a.ts", "function f() {\n", braces, labels),
        ("a.c", "void f() {\n", braces, labels),
        ("a.cpp", "void f() {\n", braces, labels),
        ("a.java", "class A { void f() {\n", braces, labels),
        ("a.cs", "class A { void f() {\n", braces, labels),
        ("a.kt", "fun f() {\n", braces, labels),
        ("a.swift", "func f() {\n", &bare, bare_labels),
        ("a.go", "func f() {\n", &bare, bare_labels),
        ("a.rs", "fn f() {\n", &bare, bare_labels),
        (
            "a.rb",
            "def f\n",
            "if a\nLINES_50\nelsif b\nLINES_50\nelse\nLINES_50\nend\nend\n",
            ["if a", "elsif b", "else"],
        ),
        (
            "a.py",
            "def f():\n",
            "  if a:\nLINES_50\n  elif b:\nLINES_50\n  else:\nLINES_50\n",
            ["if a", "elif b", "else"],
        ),
    ];
    for (name, start, rest, labels) in cases {
        let end = if start.starts_with("class") {
            "}\n"
        } else {
            ""
        };
        let mut source = filled(&(start.to_owned() + rest + end));
        if name == "a.py" {
            source = source.replace("call(", "    call(");
        }
        let found = blocks(name, &source);
        let found: Vec<&str> = found
            .iter()
            .map(|line| line.rsplit("| ").next().unwrap())
            .collect();
        assert_eq!(found, labels, "{name}");
    }
}

#[test]
fn a_table_of_values_has_no_parts() {
    let entry = format!("    Post(\n{}    ),\n", "        1,\n".repeat(12));
    let source = format!("val posts = listOf(\n{})\n", entry.repeat(12));
    assert_eq!(blocks("a.kt", &source), [""; 0]);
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
    // The lines are those of the errors, not all that is around them.
    let good = "    fn good() {}\n";
    let source =
        format!("impl A {{\n{good}    fn b( {{}}\n{good}{good}{good}    fn 1() {{}}\n}}\n");
    let json = outline_of("b.rs", source);
    let lines = [json!({"start": 3, "end": 3}), json!({"start": 7, "end": 7})];
    assert_eq!(json["data"]["unparsed"], json!(lines));
    assert_eq!(json["data"]["more_unparsed"], 0);
    let json = outline_of("c.rs", "fn 1() {}\n\n".repeat(30));
    assert_eq!(json["data"]["unparsed"].as_array().unwrap().len(), 20);
    assert_eq!(json["data"]["more_unparsed"], 10);

    let dir = directory("outline_partial");
    fs::write(dir.join("a.rs"), "fn a() {}\nfn (").unwrap();
    let text = stdout(&dir, &["outline", "a.rs"]);
    assert!(
        text.contains("| partial: could not parse line 2 |"),
        "{text}"
    );
}

#[test]
fn valid_swift_that_the_grammar_does_not_know_is_not_partial() {
    let source = "\
struct A {
    func f(result: Result<(), Error>) {
        run { _ in () }
        run { () }
        let done: () = ()
        finish(returning: ( ), \"漢字\", ())
        switch result {
        case .success(()): return ()
        case .failure: break
        }
        nonisolated(unsafe) var count = 0
        register { (self: Self, _) in self.f() }
        do { try g() } catch A.b, C.d, E.f { } catch is G, H.i(let j) { }
    }
    enum State {
        case ready(
            count: Int,
            size: Int,
        )
    }
}

@available(iOS 17, *)
#Preview {
    Text(\"\")
}

func g(a: () -> Void = {}, b: () = ()) -> () {}
";
    let json = outline_of("a.swift", source);
    assert_eq!(json["data"]["partial"], false);
    assert_eq!(json["data"]["unparsed"], json!([]));
    assert_eq!(
        listed(&json),
        [
            "1-21 struct A",
            "2-14 method A::f",
            "15-20 enum A::State",
            "28-28 function g"
        ]
    );
    // Nothing of the stand-ins shows.
    let signature = &json["data"]["symbols"][3]["signature"];
    assert_eq!(signature, "func g(a: () -> Void = {}, b: () = ()) -> ()");

    // Real errors beside it are still reported.
    let json = outline_of("b.swift", format!("{source}func h( {{\n"));
    assert_eq!(json["data"]["unparsed"], json!([{"start": 29, "end": 29}]));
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
