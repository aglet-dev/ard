//! `ard outline` of directories, and of several paths.

mod common;

use std::collections::BTreeSet;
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

/// Text output of a call that works.
fn run(dir: &Path, args: &[&str]) -> String {
    let output = ard(args).current_dir(dir).output().unwrap();
    assert_eq!(text(&output.stderr), "", "{args:?}");
    assert!(output.status.success(), "{args:?}");
    // Paths in Windows are the only difference.
    text(&output.stdout).replace('\\', "/")
}

fn run_json(dir: &Path, args: &[&str]) -> Value {
    let output = ard(args).arg("--json").current_dir(dir).output().unwrap();
    assert_eq!(text(&output.stderr), "", "{args:?}");
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["schema"], 1);
    assert_eq!(json["command"], "outline");
    json
}

/// Characters between the first line and the hints.
fn body_chars(out: &str) -> usize {
    let is_hint = |line: &&str| line.starts_with("next: ") || line.starts_with("one directory: ");
    let body = out.lines().skip(1).filter(|line| !is_hint(line));
    body.map(|line| line.chars().count() + 1).sum()
}

const READER: &str = "\
const LIMIT: usize = 5;

pub struct Reader {
    file: File,
}

impl Reader {
    pub fn open() {
        fn local() {}
    }
    fn close(&self) {}
}

impl Drop for Reader {
    fn drop(&mut self) {}
}

pub fn parse() {}

#[cfg(test)]
mod tests {
    fn helper() {}
}
";

fn project(name: &str) -> PathBuf {
    let dir = directory(name);
    write(
        &dir,
        &[
            (".gitignore", "/build\n*.log\n"),
            (".hidden/a.rs", "fn hidden() {}\n"),
            ("build/out.rs", "fn built() {}\n"),
            ("Cargo.toml", "[package]\nname = \"a\"\n"),
            ("debug.log", "x\n"),
            ("logo.bin", "\0\0\0"),
            ("src/lib.rs", "mod reader;\npub use reader::Reader;\n"),
            ("src/net/limits.rs", "const A: u8 = 1;\nconst B: u8 = 2;\n"),
            ("src/reader.rs", READER),
        ],
    );
    dir
}

#[test]
fn a_directory_shows_every_file_and_what_it_defines() {
    let dir = project("overview_project");
    let expected = "\
. | 5 files, 29 lines
others: Cargo.toml 2, logo.bin
src/:
lib.rs 2
reader.rs 23 | Reader{open, close}, parse
src/net/:
limits.rs 2 | A, B
";
    assert_eq!(run(&dir, &["outline"]), expected);
    assert_eq!(run(&dir, &["outline", "."]), expected);
    let src = run(&dir, &["outline", "src"]);
    assert_eq!(
        src,
        "src | 3 files, 27 lines\nlib.rs 2\nreader.rs 23 | Reader{open, close}, parse\n\
         src/net/:\nlimits.rs 2 | A, B\n"
    );
    // Slashes at the end, and absolute paths, are as good.
    assert_eq!(run(&dir, &["outline", "src/"]).lines().count(), 5);
    let absolute = run(&dir, &["outline", dir.join("src").to_str().unwrap()]);
    assert!(
        absolute.contains("src/net/:\nlimits.rs 2 | A, B\n"),
        "{absolute}"
    );
}

#[test]
fn ignored_and_hidden_files_are_listed_on_request() {
    let dir = project("overview_ignored");
    let all = run(&dir, &["outline", "--no-ignore", "--hidden"]);
    for line in [
        "others: .gitignore 2, Cargo.toml 2, debug.log 1, logo.bin",
        ".hidden/:",
    ] {
        assert!(all.lines().any(|one| one == line), "{line}: {all}");
    }
    assert!(all.contains("build/:\nout.rs 1 | built\n"), "{all}");
    let hidden = run(&dir, &["outline", "--hidden"]);
    assert!(
        hidden.contains("a.rs 1 | hidden") && !hidden.contains("build/"),
        "{hidden}"
    );

    // A directory in which everything is ignored is not simply empty.
    write(&dir, &[("logs/a.log", "x\n")]);
    fs::create_dir(dir.join("empty")).unwrap();
    assert_eq!(run(&dir, &["outline", "empty"]), "empty | no files\n");
    assert_eq!(
        run(&dir, &["outline", "logs"]),
        "logs | no files\n\
         ignore rules left out some files; to list them, too: ard outline logs --no-ignore\n"
    );
}

#[test]
fn json_says_the_same_as_text() {
    let dir = project("overview_json");
    write(&dir, &[("src/net/data.txt", "a\nb")]);
    let json = run_json(&dir, &["outline"]);
    assert_eq!(
        (&json["truncated"], &json["next"]),
        (&json!(false), &Value::Null)
    );
    let data = &json["data"];
    assert_eq!(
        (&data["total_files"], &data["total_lines"]),
        (&json!(6), &json!(31))
    );
    let files = data["files"].as_array().unwrap();
    let file = |name: &str| {
        let is_named = |file: &&Value| {
            let path = file["path"].as_str().unwrap();
            path.replace('\\', "/") == name
        };
        files.iter().find(is_named).unwrap()
    };
    assert_eq!(files.len(), 6);
    assert_eq!(file("logo.bin")["lines"], Value::Null);
    assert_eq!(file("src/net/data.txt")["lines"], 2);
    assert_eq!(
        file("src/reader.rs")["symbols"],
        json!([{"name": "Reader", "members": ["open", "close"]}, {"name": "parse", "members": []}])
    );
}

#[test]
fn many_files_of_a_type_that_has_no_outline_are_only_counted() {
    let dir = directory("overview_groups");
    for n in 0..7 {
        write(&dir, &[(&format!("icons/{n}.svg"), "<svg/>\n")]);
    }
    write(
        &dir,
        &[("icons/index.html", "a\n"), ("icons/a.rs", "fn a() {}\n")],
    );
    let out = run(&dir, &["outline"]);
    assert_eq!(
        out,
        ". | 9 files\nicons/:\na.rs 1 | a\nothers: index.html 1, 7 .svg\n"
    );
    let json = run_json(&dir, &["outline", "icons"]);
    assert_eq!(
        json["data"]["groups"],
        json!([{"directory": "icons", "extension": "svg", "files": 7}])
    );
    assert_eq!(json["data"]["total_lines"], Value::Null);
}

/// 40 directories of 25 files each, in two levels.
fn large(name: &str) -> PathBuf {
    let dir = directory(name);
    for package in 0..8 {
        for module in 0..5 {
            for file in 0..25 {
                let path = format!("package_{package}/module_{module}/file_{file}.rs");
                let source = format!("fn first_{file}() {{}}\n\nstruct Second{file};\n");
                write(&dir, &[(&path, &source)]);
            }
        }
    }
    write(
        &dir,
        &[("tests/a.rs", "fn a() {}\n"), ("zebra/b.rs", "fn b() {}\n")],
    );
    dir
}

#[test]
fn a_large_tree_fits_every_budget_and_accounts_for_every_file() {
    let dir = large("overview_large");
    let mut listed = Vec::new();
    for budget in [400, 1500, 6000, 12_000, 40_000, 200_000] {
        let max = budget.to_string();
        let out = run(&dir, &["outline", "--max-chars", &max]);
        assert!(body_chars(&out) <= budget, "{budget}: {}", body_chars(&out));
        assert!(out.starts_with(". | 1002 files"), "{out}");

        let json = run_json(&dir, &["outline", "--max-chars", &max]);
        let data = &json["data"];
        let closed = data["directories"].as_array().unwrap();
        let closed: u64 = closed
            .iter()
            .map(|one| one["files"].as_u64().unwrap())
            .sum();
        let files = data["files"].as_array().unwrap().len();
        assert_eq!(files as u64 + closed, 1002, "{budget}");
        assert_eq!(json["truncated"], false, "{budget}");
        listed.push(files);
    }
    assert!(listed.is_sorted(), "{listed:?}");
    assert_eq!((listed[0], *listed.last().unwrap()), (2, 1002));

    // Small directories are listed, large ones as far as there is room.
    let out = run(&dir, &["outline", "--max-chars", "1500"]);
    assert!(
        out.contains("\npackage_7/ 125 rs files\ntests/:\na.rs 1 | a\nzebra/:\n"),
        "{out}"
    );
    let hint = "\none directory: ard outline package_4";
    assert!(out.contains(hint), "{out}");
}

#[test]
fn a_directory_with_more_files_than_fit_is_continued() {
    let dir = directory("overview_flat");
    let expected: BTreeSet<String> = (0..300).map(|n| format!("file_{n}.rs")).collect();
    for name in &expected {
        write(&dir, &[(name, "fn a() {}\n")]);
    }
    write(&dir, &[("sub/a.rs", "fn a() {}\n")]);
    let mut seen = BTreeSet::new();
    let mut args = vec![
        "outline".to_owned(),
        "--max-chars".to_owned(),
        "1000".to_owned(),
    ];
    for page in 0.. {
        let call: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = run(&dir, &call);
        assert!(body_chars(&out) <= 1000);
        if page == 0 {
            // Before the files, or it would only be found at the end.
            assert!(out.contains(" | truncated\nsub/ 1 rs file\n"), "{out}");
        }
        for line in out.lines().skip(1).filter(|line| line.starts_with("file_")) {
            let name = line.split(' ').next().unwrap();
            assert!(seen.insert(name.to_owned()), "twice: {name}");
        }
        let json = run_json(&dir, &call);
        let Some(next) = json["next"].as_array() else {
            assert!(!out.contains("next: "));
            break;
        };
        args = next
            .iter()
            .skip(1)
            .map(|arg| arg.as_str().unwrap().to_owned())
            .collect();
        assert!(
            out.contains(&format!("next: ard {}\n", args.join(" "))),
            "{out}"
        );
    }
    assert_eq!(seen, expected);

    let output = ard(&["outline", "--skip", "9999"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("cannot skip 9999"));
}

#[test]
fn names_are_chosen_by_what_they_tell() {
    let dir = directory("overview_names");
    write(
        &dir,
        &[
            (
                "a.py",
                "def test_a():\n    x\n    y\n    z\n\ndef run():\n    pass\n",
            ),
            (
                "Shop.java",
                "class Shop {\n  Shop() {}\n  void sell() {}\n  static class Till {}\n}\n",
            ),
            ("b.go", "package b\n\nfunc (r *Reader) Open() {\n}\n"),
            (
                "c.cs",
                "namespace A.B\n{\n    class Cart\n    {\n        void Add() {}\n    }\n}\n",
            ),
            ("c2.cs", "namespace A.B;\nclass Shelf { void Add() {} }\n"),
            (
                "d.rb",
                "module Shop\n  class Item\n    def price\n    end\n  end\nend\n",
            ),
            ("e.min.js", &format!("{}\n", "function a(){}".repeat(100))),
        ],
    );
    let out = run(&dir, &["outline"]);
    assert_eq!(
        out,
        ". | 7 files, 32 lines\n\
         Shop.java 5 | Shop{sell, Till}\n\
         a.py 7 | test_a, run\n\
         b.go 4 | Reader{Open}\n\
         c.cs 7 | Cart{Add}\n\
         c2.cs 2 | Shelf{Add}\n\
         d.rb 6 | Item{price}\n\
         e.min.js 1\n"
    );
    // With too little room for all, longer functions come before shorter ones,
    // and tests last.
    let mut source = "def test_it():\n    x\n    y\n    z\n".to_owned();
    for n in 0..9 {
        source += &format!("def function_{n}():\n    pass\n");
    }
    write(
        &dir,
        &[("f/a.py", &(source + "def longest():\n    x\n    y\n"))],
    );
    let out = run(&dir, &["outline", "f", "--max-chars", "60"]);
    let expected =
        "f | 1 file, 25 lines\na.py 25 | function_0, function_1, function_2, longest, +7\n";
    assert_eq!(out, expected);
}

#[cfg(feature = "markdown")]
#[test]
fn documents_show_their_headings_unless_there_are_many() {
    let dir = directory("overview_documents");
    write(
        &dir,
        &[
            (
                "README.md",
                "# Title\n\n## Setup\n\n### Linux\n\n## Usage\n",
            ),
            ("a.rs", "fn a() {}\n"),
            ("LICENSE", "x\n"),
        ],
    );
    for n in 0..7 {
        write(&dir, &[(&format!("notes/{n}.md"), "# One\n")]);
    }
    assert_eq!(
        run(&dir, &["outline"]),
        ". | 10 files\nREADME.md 7 | Setup{Linux}, Usage\na.rs 1 | a\nothers: LICENSE 1\n\
         notes/:\nothers: 7 .md\n"
    );
}

#[cfg(unix)]
#[test]
fn links_and_unreadable_files_are_shown_as_such() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = directory("overview_links");
    write(
        &dir,
        &[
            ("AGENTS.txt", "a\n"),
            ("src/a.rs", "fn a() {}\n"),
            ("b.rs", "fn b() {}\n"),
        ],
    );
    symlink("AGENTS.txt", dir.join("CLAUDE.md")).unwrap();
    symlink("src", dir.join("link")).unwrap();
    symlink("missing", dir.join("broken")).unwrap();
    let out = run(&dir, &["outline"]);
    let others = "others: AGENTS.txt 1, CLAUDE.md -> AGENTS.txt, broken -> missing, link -> src";
    assert!(out.lines().any(|line| line == others), "{out}");
    assert_eq!(out.matches("a.rs").count(), 1);
    // A link that is named itself is followed.
    assert_eq!(
        run(&dir, &["outline", "link"]),
        "link | 1 file, 1 line\na.rs 1 | a\n"
    );

    fs::set_permissions(dir.join("b.rs"), fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(dir.join("b.rs")).is_err() {
        let out = run(&dir, &["outline"]);
        assert!(
            out.contains("\nb.rs\n") && out.contains("\nnot read: b.rs: "),
            "{out}"
        );
    }
}

#[test]
fn several_paths_share_one_budget() {
    let dir = project("overview_several");
    let both = run(&dir, &["outline", "src/reader.rs", "src/net"]);
    let file = run(&dir, &["outline", "src/reader.rs"]);
    let net = run(&dir, &["outline", "src/net"]);
    assert_eq!(both, file + &net);

    // Following `next:` shows the same symbols as without a limit.
    let paths = [
        "outline",
        "src/reader.rs",
        "src/lib.rs",
        "src/net/limits.rs",
    ];
    let is_symbol = |line: &&str| line.starts_with(|c: char| c.is_ascii_digit());
    let whole = run(&dir, &paths);
    let whole: Vec<&str> = whole.lines().filter(is_symbol).collect();
    let mut args: Vec<String> = paths.iter().map(|&arg| arg.to_owned()).collect();
    args.extend(["--max-chars".to_owned(), "150".to_owned()]);
    let mut shown = Vec::new();
    loop {
        let call: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = run(&dir, &call);
        shown.extend(out.lines().filter(is_symbol).map(str::to_owned));
        let json = run_json(&dir, &call);
        assert_eq!(json["truncated"], json["next"].is_array());
        let Some(next) = json["next"].as_array() else {
            break;
        };
        args = next
            .iter()
            .skip(1)
            .map(|arg| arg.as_str().unwrap().to_owned())
            .collect();
        assert!(shown.len() <= whole.len(), "{args:?}");
    }
    assert_eq!(shown, whole);

    // One that fails does not keep the others from being shown.
    fs::write(dir.join("notes.txt"), "Nothing to outline.\n").unwrap();
    let output = ard(&["outline", "missing.rs", "src/net", "notes.txt"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(text(&output.stdout).replace('\\', "/"), net);
    let errors = text(&output.stderr);
    assert!(
        errors.starts_with("error: cannot read 'missing.rs'"),
        "{errors}"
    );
    assert_eq!(errors.lines().count(), 2, "{errors}");
    let json = run_json(&dir, &["outline", "missing.rs", "src/net"]);
    assert_eq!((&json["ok"], &json["error"]), (&json!(false), &Value::Null));
    assert_eq!(json["data"]["outlines"][0]["error"]["code"], "io");
    assert_eq!(json["data"]["outlines"][1]["total_files"], 1);
}

#[test]
fn reading_a_directory_points_to_its_outline() {
    let dir = project("overview_read");
    let output = ard(&["src"]).current_dir(&dir).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let error = text(&output.stderr);
    assert!(
        error.ends_with("it is a directory; list it with 'ard outline src'\n"),
        "{error}"
    );
}
