//! `ard diff` end to end, in repositories of git and jj made for each test.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use common::{ard, directory, json_error, text};
use serde_json::{Value, json};

/// A repository, and settings that keep those of the developer out.
struct Repo {
    root: PathBuf,
}

impl Repo {
    fn empty(name: &str) -> Self {
        Self {
            root: directory(&format!("diff_{name}")),
        }
    }

    fn git(name: &str) -> Self {
        let repo = Self::empty(name);
        repo.run("git", &["init", "--quiet", "--initial-branch=main"]);
        repo
    }

    /// `None` where jj is missing. CI sets the variable where it must not be.
    fn jj(name: &str, option: &str) -> Option<Self> {
        let version = Command::new("jj").arg("--version").output();
        if version.is_err() {
            assert!(
                std::env::var_os("ARD_TEST_NEEDS_JJ").is_none(),
                "jj is missing"
            );
            eprintln!("SKIPPED: jj is not installed, so nothing was tested here");
            return None;
        }
        let repo = Self::empty(name);
        repo.run("jj", &["git", "init", option]);
        Some(repo)
    }

    fn isolate(&self, command: &mut Command) {
        let beside = self.root.with_extension("config");
        fs::write(&beside, "").unwrap();
        for role in ["AUTHOR", "COMMITTER"] {
            command.env(format!("GIT_{role}_NAME"), "Test");
            command.env(format!("GIT_{role}_EMAIL"), "test@example.com");
        }
        command
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", &beside)
            .env("JJ_CONFIG", &beside)
            .env("JJ_USER", "Test")
            .env("JJ_EMAIL", "test@example.com")
            .env_remove("GIT_DIR")
            .stdin(Stdio::null());
    }

    fn call(&self, program: &str, args: &[&str]) -> Output {
        let mut command = Command::new(program);
        command.args(args).current_dir(&self.root);
        self.isolate(&mut command);
        command.output().unwrap()
    }

    /// Runs a tool that must succeed and returns its standard output.
    fn run(&self, program: &str, args: &[&str]) -> String {
        let output = self.call(program, args);
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{program} {args:?}: {errors}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn write(&self, name: &str, content: impl AsRef<[u8]>) {
        let path = self.root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn commit(&self) {
        self.run("git", &["add", "--all"]);
        self.run("git", &["commit", "--quiet", "--message=x"]);
    }

    fn output_in(&self, dir: &str, args: &[&str]) -> Output {
        let mut command = ard(&[&["diff"], args].concat());
        command.current_dir(self.root.join(dir));
        self.isolate(&mut command);
        command.output().unwrap()
    }

    fn diff_in(&self, dir: &str, args: &[&str]) -> String {
        let output = self.output_in(dir, args);
        assert_eq!(text(&output.stderr), "", "{args:?}");
        assert_eq!(output.status.code(), Some(0), "{args:?}");
        text(&output.stdout).to_owned()
    }

    fn diff(&self, args: &[&str]) -> String {
        self.diff_in("", args)
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.diff(&[&["--json"], args].concat())).unwrap()
    }

    /// Message of a call that fails with this exit code.
    fn error(&self, args: &[&str], code: i32) -> String {
        let output = self.output_in("", args);
        assert_eq!(output.status.code(), Some(code), "{args:?}");
        assert_eq!(text(&output.stdout), "", "{args:?}");
        text(&output.stderr).to_owned()
    }

    /// Continues with the command that each result names. Returns the results.
    fn follow(&self, args: &[&str]) -> Vec<Value> {
        let mut results = vec![self.json(args)];
        while let Some(next) = results.last().unwrap()["next"].as_array().cloned() {
            let next: Vec<&str> = next[2..].iter().map(|arg| arg.as_str().unwrap()).collect();
            results.push(self.json(&next));
            assert!(results.len() < 2000, "{next:?}");
        }
        results
    }
}

/// Path, status and names of the changed symbols of every file.
fn files(json: &Value) -> Vec<(&str, &str, Vec<String>)> {
    let files = json["data"]["files"].as_array().unwrap();
    let names = |file: &Value| {
        let symbols = file["symbols"].as_array().cloned().unwrap_or_default();
        let name = |symbol: &Value| {
            let change = symbol["change"].as_str().unwrap();
            format!("{change} {}", symbol["name"].as_str().unwrap())
        };
        symbols.iter().map(name).collect()
    };
    files
        .iter()
        .map(|file| {
            (
                file["path"].as_str().unwrap(),
                file["status"].as_str().unwrap(),
                names(file),
            )
        })
        .collect()
}

/// `+text`, `-text` or ` text` for every line of the first file.
fn lines(json: &Value) -> Vec<String> {
    let hunks = json["data"]["files"][0]["hunks"].as_array().unwrap();
    let lines = hunks
        .iter()
        .flat_map(|hunk| hunk["lines"].as_array().unwrap());
    lines
        .map(|line| {
            let mark = match line["op"].as_str().unwrap() {
                "added" => '+',
                "removed" => '-',
                _ => ' ',
            };
            format!("{mark}{}", line["text"].as_str().unwrap())
        })
        .collect()
}

const OLD: &str = "\
use std::fs;

struct Reader {
    path: String,
}

impl Reader {
    fn open(&self) -> usize {
        1
    }

    fn close(&self) {
        drop(self);
    }
}

fn obsolete() {
    todo!()
}

fn main() {
    println!(\"a\");
}
";

const NEW: &str = "\
use std::fs;
use std::io;

struct Reader {
    path: String,
}

impl Reader {
    fn open(&self) -> usize {
        2
    }

    fn close(&self) {
        drop(self);
    }
}

fn main() {
    println!(\"a\");
}

struct Writer;

impl Writer {
    fn write(&self) {}
}
";

#[test]
fn a_small_change_is_printed_whole() {
    let repo = Repo::git("small");
    repo.write("src/a.rs", OLD);
    repo.write("b.txt", "one\n");
    repo.commit();
    assert_eq!(
        repo.diff(&[]),
        "uncommitted changes | no changes | not truncated\n"
    );
    repo.write("src/a.rs", OLD.replace("        1\n", "        2\n"));
    repo.write("b.txt", "one\ntwo");
    repo.write("new file.txt", "x\n");
    let expected = "\
uncommitted changes | 3 files, +3 -1 | not truncated
b.txt | +1 -0
@@
   1 | one
   2 + two
     \\ no line break at the end of the file
src/a.rs | +1 -1
@@ method Reader::open
   6 | 
   7 | impl Reader {
   8 |     fn open(&self) -> usize {
   9 -         1
   9 +         2
  10 |     }
  11 | 
  12 |     fn close(&self) {
new file.txt | +1 -0 | new, untracked
@@
   1 + x
";
    assert_eq!(repo.diff(&[]), expected);
    // Staged or not makes no difference.
    repo.run("git", &["add", "--all"]);
    let staged = expected.replace("new, untracked", "new");
    let mut sorted: Vec<&str> = staged.lines().collect();
    let output = repo.diff(&[]);
    let mut lines: Vec<&str> = output.lines().collect();
    sorted.sort();
    lines.sort();
    assert_eq!(lines, sorted);
}

#[test]
fn a_large_change_gets_an_overview_with_what_changed_in_each_file() {
    let repo = Repo::git("overview");
    repo.write("a.rs", OLD);
    repo.write("gone.py", "def f():\n    pass\n\ndef g():\n    pass\n");
    repo.write("notes.md", "x\n");
    repo.commit();
    repo.write("a.rs", NEW);
    fs::remove_file(repo.root.join("gone.py")).unwrap();
    repo.write("notes.md", "y\n");
    repo.write("new.go", "package a\n\nfunc F() {}\n");
    let output = repo.diff(&["--max-chars", "400"]);
    let expected = "\
uncommitted changes | files 1-4 of 4, +9 -11 without the 1 untracked | overview | not truncated
       +8 -5 | a.rs | Reader::open, -obsolete, +Writer
       +0 -5 | gone.py | deleted | f, g
       +1 -1 | notes.md
       +3 -0 | new.go | new, untracked | F
one file: ard diff --max-chars 400 a.rs
one symbol: ard diff --max-chars 400 a.rs Reader::open
";
    assert_eq!(output, expected);
    assert_eq!(
        repo.diff(&["--stat"]),
        expected.replace(" --max-chars 400", "")
    );
    assert_eq!(
        files(&repo.json(&["--stat"])),
        [
            (
                "a.rs",
                "modified",
                vec![
                    "changed Reader::open".to_owned(),
                    "removed obsolete".to_owned(),
                    "added Writer".to_owned()
                ]
            ),
            (
                "gone.py",
                "deleted",
                vec!["removed f".to_owned(), "removed g".to_owned()]
            ),
            ("notes.md", "modified", vec![]),
            ("new.go", "added", vec!["added F".to_owned()]),
        ]
    );
}

#[test]
fn one_function_shows_only_its_own_lines() {
    let repo = Repo::git("symbol");
    repo.write("a.rs", OLD);
    repo.commit();
    repo.write("a.rs", NEW);
    assert_eq!(
        repo.diff(&["a.rs", "open"]),
        "\
a.rs | method Reader::open | +1 -1 | uncommitted changes | lines 1-4 of 4 | not truncated
@@
   9 |     fn open(&self) -> usize {
   9 -         1
  10 +         2
  11 |     }
"
    );
    // Only in the old version, and only in the new one.
    let gone = repo.json(&["a.rs", "obsolete"]);
    assert_eq!(gone["data"]["symbol"]["change"], "removed");
    assert!(gone["data"]["symbol"]["new"].is_null());
    assert_eq!(lines(&gone), ["-fn obsolete() {", "-    todo!()", "-}"]);
    let new = repo.json(&["a.rs", "Writer.write"]);
    assert_eq!(new["data"]["symbol"]["name"], "Writer::write");
    assert_eq!(lines(&new), ["+    fn write(&self) {}"]);
    // A type stands for all of it: here the struct and its impl block.
    let whole = repo.json(&["a.rs", "Writer"]);
    assert_eq!(whole["data"]["symbol"]["added"], 4);

    assert_eq!(
        repo.diff(&["a.rs", "close"]),
        "a.rs | method Reader::close | +0 -0 | uncommitted changes | not truncated\n"
    );
    assert_eq!(
        repo.error(&["a.rs", "opn"], 1),
        "error: no symbol 'opn' in 'a.rs', before or after the change\n\
         similar: Reader::open\n\
         all changed symbols: ard diff --stat a.rs\n"
    );
    assert_eq!(
        repo.diff(&["a.rs", "--stat"]),
        "\
a.rs | +8 -5 | uncommitted changes | symbols 1-3 of 3 | not truncated
       +1 -1 |          9-11 | method Reader::open
       +0 -3 |     old 17-19 | removed function obsolete
       +4 -0 |         22-22 | new struct Writer
       +1 -0 |               | outside of symbols
one symbol: ard diff a.rs Reader::open
"
    );
}

#[test]
fn a_part_of_a_long_function_is_found_but_not_listed() {
    let repo = Repo::git("part");
    let calls = |name: &str, last: &str| {
        let lines = "        call();\n".repeat(60);
        format!("    {name}(() => {{\n{lines}        {last};\n    }});\n")
    };
    let source = |second: &str| {
        let parts = calls("first", "end()") + &calls("second", second);
        format!("function long() {{\n{parts}}}\n")
    };
    repo.write("a.js", source("end()"));
    repo.commit();
    repo.write("a.js", source("changed()"));
    assert_eq!(
        files(&repo.json(&["--stat"]))[0].2,
        ["changed long".to_owned()]
    );
    let outline = repo_outline(&repo, "a.js");
    assert!(outline.contains("block | second"), "{outline}");
    let part = repo.json(&["a.js", "second"]);
    assert_eq!(part["data"]["symbol"]["kind"], "block");
    assert_eq!(part["data"]["symbol"]["added"], 1);
    assert_eq!(repo.json(&["a.js", "first"])["data"]["symbol"]["added"], 0);
}

fn repo_outline(repo: &Repo, file: &str) -> String {
    let output = ard(&["outline", file]).current_dir(&repo.root).output();
    text(&output.unwrap().stdout).to_owned()
}

#[test]
fn of_several_functions_with_the_name_only_changed_ones_count() {
    let repo = Repo::git("ambiguous");
    let class = |name: &str, value: u32| {
        format!("class {name}:\n    def run(self):\n        return {value}\n\n")
    };
    repo.write("a.py", class("A", 1) + &class("B", 1) + &class("C", 1));
    repo.commit();
    repo.write("a.py", class("A", 1) + &class("B", 2) + &class("C", 1));
    assert_eq!(
        repo.json(&["a.py", "run"])["data"]["symbol"]["name"],
        "B::run"
    );
    repo.write("a.py", class("A", 1) + &class("B", 2) + &class("C", 2));
    assert_eq!(
        repo.error(&["a.py", "run"], 3),
        "error: 'run' is the name of 2 symbols that changed in 'a.py'\n       \
         +1 -1 |           6-7 | method B::run\n       \
         +1 -1 |         10-11 | method C::run\n\
         select one: ard diff a.py ::B::run\n"
    );
    let output = repo.output_in("", &["--json", "a.py", "run"]);
    assert_eq!(output.status.code(), Some(3));
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["error"]["code"], "ambiguous");
    assert_eq!(json["data"]["candidates"][1]["name"], "C::run");
    assert_eq!(
        repo.json(&["a.py", "::B::run"])["data"]["symbol"]["added"],
        1
    );
}

#[test]
fn following_the_next_commands_shows_every_line_once() {
    let repo = Repo::git("follow");
    let line = |n: usize| format!("line {n} of a file with 漢字\n");
    let old: Vec<String> = (1..=400).map(line).collect();
    let mut new = old.clone();
    for n in (0..400).step_by(9) {
        new[n] = format!("changed {n}\n");
    }
    repo.write("a b.txt", old.concat());
    repo.commit();
    repo.write("a b.txt", new.concat());

    let whole = lines(&repo.json(&["a b.txt", "--max-chars", "1000000"]));
    // The same lines as those of git itself.
    let patch = repo.run("git", &["diff"]);
    let expected: Vec<&str> = patch
        .lines()
        .skip(4)
        .filter(|line| !line.starts_with("@@"))
        .collect();
    assert_eq!(whole, expected);

    for limit in ["400", "3000"] {
        let pages = repo.follow(&["a b.txt", "--max-chars", limit]);
        assert!(pages.len() > 3);
        assert_eq!(pages.iter().flat_map(lines).collect::<Vec<_>>(), whole);
        for page in &pages[..pages.len() - 1] {
            assert_eq!(page["truncated"], true);
        }
    }
    let text = repo.diff(&["a b.txt", "--max-chars", "500"]);
    let next = text.lines().last().unwrap();
    assert!(
        next.starts_with("next: ard diff --max-chars 500 --skip ") && next.contains("a b.txt"),
        "{next}"
    );

    for n in 0..60 {
        repo.write(&format!("many/f{n:02}.txt"), "x\n");
    }
    let pages = repo.follow(&["--max-chars", "700"]);
    assert_eq!(
        pages[0]["data"]["directories"],
        json!([{"path": "many", "files": 60}])
    );
    let paths: Vec<String> = pages
        .iter()
        .flat_map(|page| files(page).into_iter().map(|file| file.0.to_owned()))
        .collect();
    assert_eq!(paths.len(), 61);
    assert!(paths[1..].is_sorted());
}

#[test]
fn long_lines_show_where_they_differ_and_can_be_read_on() {
    let repo = Repo::git("long");
    let long = |middle: &str| format!("{}{middle}{}\n", "a".repeat(5000), "b".repeat(5000));
    repo.write("bundle.js", long("[old]"));
    repo.commit();
    repo.write("bundle.js", long("[new]"));
    let output = repo.diff(&[]);
    assert!(output.contains("[truncated 4926 chars] ...aaa"), "{output}");
    assert!(output.contains("[old]bbb") && output.contains("[new]bbb"));
    assert!(output.contains("also cut: 1 more line"));

    let mut pieces = String::new();
    for page in repo.follow(&["bundle.js", "--skip", "1", "--col", "1"]) {
        pieces += &lines(&page)[0][1..];
    }
    assert_eq!(pieces + "\n", long("[new]"));
    assert!(
        repo.error(&["bundle.js", "--skip", "1", "--col", "99999"], 2)
            .contains("past the end")
    );
}

#[test]
fn everything_that_can_happen_to_a_file_is_named() {
    let repo = Repo::git("kinds");
    let long = "some line\n".repeat(20);
    repo.write("old name.txt", &long);
    repo.write("moved.txt", long.replace("some", "any"));
    repo.write("crlf.txt", "a\r\nb\r\n");
    repo.write("binary", b"a\0b");
    let (japanese, _, _) = encoding_rs::SHIFT_JIS.encode("設定を読み込みます。\n設定\n");
    repo.write("sjis.txt", &japanese);
    repo.commit();

    fs::rename(
        repo.root.join("old name.txt"),
        repo.root.join("new name.txt"),
    )
    .unwrap();
    fs::rename(repo.root.join("moved.txt"), repo.root.join("sub.txt")).unwrap();
    repo.write("sub.txt", long.replace("some", "any") + "more\n");
    repo.write("crlf.txt", "a\nb\n");
    repo.write("binary", b"a\0c");
    let (japanese, _, _) = encoding_rs::SHIFT_JIS.encode("設定を読み込みます。\n変更\n");
    repo.write("sjis.txt", &japanese);
    repo.run("git", &["add", "--all"]);
    repo.write("untracked.bin", b"\0");

    let output = repo.diff(&["--stat"]);
    for line in [
        "             | binary | binary\n",
        "       +2 -2 | crlf.txt | line breaks CRLF to LF\n",
        "       +0 -0 | new name.txt | renamed from old name.txt\n",
        "       +1 -1 | sjis.txt | shift_jis (guessed)\n",
        "       +1 -0 | sub.txt | renamed from moved.txt\n",
        "             | untracked.bin | new, untracked, binary\n",
    ] {
        assert!(output.contains(line), "{line}{output}");
    }
    // Either name of a renamed file finds it.
    for name in ["sub.txt", "moved.txt"] {
        assert!(repo.diff(&["--", name]).contains("renamed from moved.txt"));
        assert_eq!(lines(&repo.json(&["--", name])).last().unwrap(), "+more");
    }
    assert_eq!(
        lines(&repo.json(&["sjis.txt"])),
        [" 設定を読み込みます。", "-設定", "+変更"]
    );
    // Lines that differ in nothing else show it.
    assert_eq!(
        lines(&repo.json(&["crlf.txt"])),
        ["-a\u{240D}", "-b\u{240D}", "+a", "+b"]
    );
}

#[cfg(unix)]
#[test]
fn permissions_and_links_are_named() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let repo = Repo::git("modes");
    repo.write("run.sh", "x\n");
    repo.write("file", "x\n");
    repo.commit();
    let mode = fs::Permissions::from_mode(0o755);
    fs::set_permissions(repo.root.join("run.sh"), mode).unwrap();
    fs::remove_file(repo.root.join("file")).unwrap();
    symlink("run.sh", repo.root.join("file")).unwrap();
    symlink("nowhere", repo.root.join("link")).unwrap();
    let output = repo.diff(&["--stat"]);
    for line in [
        " +1 -1 | file | file to symbolic link\n",
        " +0 -0 | run.sh | mode 644 to 755\n",
        " +1 -0 | link | new, untracked, symbolic link\n",
    ] {
        assert!(output.contains(line), "{output}");
    }
}

#[test]
fn conflicts_and_submodules_are_marked() {
    let library = Repo::git("library");
    library.write("lib.txt", "x\n");
    library.commit();
    let repo = Repo::git("conflict");
    repo.write("a.txt", "base\n");
    repo.commit();
    repo.run("git", &["checkout", "--quiet", "-b", "other"]);
    repo.write("a.txt", "other\n");
    repo.commit();
    repo.run("git", &["checkout", "--quiet", "main"]);
    repo.write("a.txt", "main\n");
    repo.commit();
    let url = library.root.to_str().unwrap().to_owned();
    let allow = "protocol.file.allow=always";
    let add = ["-c", allow, "submodule", "--quiet", "add", &url, "lib"];
    repo.run("git", &add);
    repo.commit();
    assert!(
        repo.diff(&["HEAD~1..HEAD"])
            .contains("lib | +1 -0 | new, submodule")
    );

    assert!(!repo.call("git", &["merge", "other"]).status.success());
    let output = repo.diff(&[]);
    assert!(output.contains("a.txt | +4 -0 | conflict\n"), "{output}");
    assert!(output.contains("+ <<<<<<< HEAD\n"), "{output}");
}

#[test]
fn revisions_are_given_as_git_takes_them() {
    let repo = Repo::git("revisions");
    assert_eq!(repo.json(&[])["data"]["total_files"], 0);
    repo.write("a.txt", "1\n");
    // Before the first commit, everything is new.
    repo.run("git", &["add", "--all"]);
    assert_eq!(lines(&repo.json(&["a.txt"])), ["+1"]);
    repo.commit();
    repo.run("git", &["tag", "one"]);
    repo.write("a.txt", "2\n");
    repo.commit();
    repo.write("a.txt", "3\n");
    repo.run("git", &["add", "--all"]);
    repo.write("a.txt", "4\n");
    repo.write("new.txt", "\n");

    let change = |args: &[&str]| {
        let json = repo.json(args);
        assert_eq!(json["data"]["vcs"], "git");
        let title = json["data"]["comparison"].as_str().unwrap().to_owned();
        let count = json["data"]["total_files"].as_u64().unwrap();
        (title, count, lines(&json).join(" "))
    };
    let expected = |title: &str, count, lines: &str| (title.to_owned(), count, lines.to_owned());
    assert_eq!(change(&[]), expected("uncommitted changes", 2, "-2 +4"));
    assert_eq!(
        change(&["--staged"]),
        expected("staged changes", 1, "-2 +3")
    );
    assert_eq!(
        change(&["--cached", "one"]),
        expected("staged changes since one", 1, "-1 +3")
    );
    assert_eq!(
        change(&["one"]),
        expected("one to the working tree", 2, "-1 +4")
    );
    assert_eq!(change(&["one..HEAD"]), expected("one..HEAD", 1, "-1 +2"));
    assert_eq!(change(&["one...HEAD"]), expected("one...HEAD", 1, "-1 +2"));
    assert_eq!(
        change(&["one", "HEAD"]),
        expected("one to HEAD", 1, "-1 +2")
    );
    assert_eq!(
        change(&["one", "HEAD", "a.txt"]),
        expected("one to HEAD", 1, "-1 +2")
    );
    // Later commands compare the same.
    let output = repo.diff(&["one", "HEAD", "--stat"]);
    assert!(
        output.ends_with("one file: ard diff one HEAD a.txt\n"),
        "{output}"
    );

    // A name that could be both is not guessed.
    repo.write("one", "x\n");
    let message = repo.error(&["one"], 2);
    assert!(message.contains("use 'ard diff -- one'"), "{message}");
    assert_eq!(change(&["--", "one"]).2, "+x");
    repo.run("git", &["tag", "a.txt"]);
    let output = repo.diff(&["--stat"]);
    assert!(output.contains("one file: ard diff -- a.txt\n"), "{output}");
    repo.run("git", &["tag", "--delete", "a.txt"]);
    let message = repo.error(&["--", "a.txt", "--stat"], 2);
    assert_eq!(message, "error: put '--stat' before the '--'\n");
    assert_eq!(change(&["refs/tags/one", "HEAD"]).2, "-1 +2");

    let message = repo.error(&["nope"], 2);
    assert!(message.contains("'nope' has no changes and does not exist"));
    let message = repo.error(&["-r", "@-"], 2);
    assert!(message.contains("write 'ard diff A..B'"), "{message}");
    assert!(
        repo.error(&["one..HEAD", "--staged"], 2)
            .contains("--staged")
    );
    assert!(
        repo.error(&["a.txt", "x", "y"], 2)
            .contains("unexpected argument 'y'")
    );
}

#[test]
fn paths_are_those_of_the_current_directory() {
    let repo = Repo::git("subdirectory");
    repo.write("top.txt", "1\n");
    repo.write("src/deep/a.txt", "1\n");
    repo.write("src/b.txt", "1\n");
    repo.commit();
    for name in ["top.txt", "src/deep/a.txt", "src/b.txt"] {
        repo.write(name, "2\n");
    }
    let output = repo.diff_in("src/deep", &["--stat"]);
    for path in ["| ../../top.txt\n", "| a.txt\n", "| ../b.txt\n"] {
        assert!(output.contains(path), "{output}");
    }
    assert!(output.contains("one file: ard diff ../b.txt\n"), "{output}");
    assert!(
        repo.diff_in("src/deep", &["../b.txt"])
            .starts_with("../b.txt | +1 -1")
    );
    let whole = repo.root.join("top.txt");
    let output = repo.diff_in("src", &[whole.to_str().unwrap()]);
    assert!(output.starts_with("../top.txt | +1 -1"), "{output}");
    // A directory limits the change.
    assert_eq!(files(&repo.json(&["src"])).len(), 2);
    assert_eq!(files(&repo.json(&["src/deep", "--stat"])).len(), 1);
    assert!(
        repo.error(&["../outside"], 2)
            .contains("outside of the repository")
    );
    assert!(
        repo.error(&["src", "name"], 2)
            .contains("in one file, not in a directory")
    );
}

#[test]
fn settings_of_the_user_do_not_change_the_output() {
    let repo = Repo::git("settings");
    // Windows does not allow quotes in names.
    let name = if cfg!(windows) {
        "a b 漢.rs"
    } else {
        "a \"b\" 漢.rs"
    };
    repo.write(name, OLD);
    repo.write("c.txt", "1\n\n2\n");
    repo.commit();
    repo.write(name, NEW);
    repo.write("c.txt", "1\n\n3\n");
    let plain = repo.diff(&[]);
    for (name, value) in [
        ("diff.external", "false"),
        ("diff.noprefix", "true"),
        ("diff.mnemonicPrefix", "true"),
        ("diff.context", "0"),
        ("diff.interHunkContext", "50"),
        ("diff.suppressBlankEmpty", "true"),
        ("diff.renames", "copies"),
        ("diff.relative", "true"),
        ("diff.wordRegex", "."),
        ("color.ui", "always"),
        ("color.diff", "always"),
        ("core.pager", "false"),
        ("core.quotePath", "true"),
    ] {
        repo.run("git", &["config", name, value]);
        assert_eq!(repo.diff(&[]), plain, "{name}");
    }
    let mut command = ard(&["diff"]);
    repo.isolate(&mut command);
    command.current_dir(&repo.root);
    command.env("GIT_EXTERNAL_DIFF", "false");
    command
        .env("GIT_DIFF_OPTS", "--unified=0")
        .env("GIT_PAGER", "false");
    assert_eq!(text(&command.output().unwrap().stdout), plain);
}

/// Every file below, with its size and time of change.
fn state(dir: &Path) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let metadata = fs::symlink_metadata(&path).unwrap();
        if metadata.is_dir() {
            found.extend(state(&path));
        } else {
            found.push((path, metadata.len(), metadata.modified().unwrap()));
        }
    }
    found.sort();
    found
}

#[test]
fn nothing_is_written_to_a_git_repository() {
    let repo = Repo::git("untouched");
    repo.write("a.txt", "1\n");
    repo.write("b.txt", "1\n");
    repo.write("binary", b"\0");
    repo.commit();
    // Git would refresh its index for a file that only looks changed.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    repo.write("a.txt", "1\n");
    repo.write("b.txt", "2\n");
    repo.write("binary", b"\0");
    repo.write("c.txt", "3\n");
    let before = state(&repo.root);
    assert_eq!(files(&repo.json(&[])).len(), 2);
    repo.diff(&["--staged"]);
    repo.diff(&["b.txt"]);
    let after = state(&repo.root);
    let changed: Vec<_> = after.iter().filter(|file| !before.contains(file)).collect();
    assert!(
        changed.is_empty() && after.len() == before.len(),
        "{changed:?}"
    );
}

#[test]
fn a_missing_repository_or_tool_is_named() {
    // The directory for tests may be inside of a repository itself.
    let outside = std::env::temp_dir().join(format!("ard-diff-{}", std::process::id()));
    fs::create_dir_all(&outside).unwrap();
    let run = |args: &[&str]| {
        let mut command = ard(args);
        command.current_dir(&outside).env_remove("GIT_DIR");
        command.output().unwrap()
    };
    let error = json_error(&run(&["--json", "diff"]), "io");
    let message = error["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("is not in a git or jj repository"),
        "{message}"
    );
    fs::remove_dir(&outside).unwrap();

    let repo = Repo::git("no_tool");
    let mut command = ard(&["diff"]);
    let output = command
        .current_dir(&repo.root)
        .env("PATH", &repo.root)
        .output()
        .unwrap();
    // Windows also looks into the directories of the system.
    assert_eq!(
        text(&output.stderr),
        "error: 'git' is not installed, or not on PATH\n"
    );
}

#[test]
fn json_has_the_documented_fields() {
    let repo = Repo::git("json");
    repo.write("a.rs", OLD);
    repo.commit();
    repo.write("a.rs", OLD.replace("        1\n", "        2\n"));
    let json = repo.json(&[]);
    let line = |op, old: Value, new: Value, text| {
        json!({
            "op": op, "old": old, "new": new, "col": 1, "text": text,
            "truncated_chars": 0, "no_newline": false,
        })
    };
    assert_eq!(
        json,
        json!({
            "schema": 1, "ok": true, "command": "diff",
            "data": {
                "vcs": "git", "comparison": "uncommitted changes", "view": "lines",
                "symbol": null, "total_files": 1, "untracked_files": 0,
                "added": 1, "removed": 1, "skipped": 0, "remaining": 0,
                "files": [{
                    "path": "a.rs", "old_path": null, "status": "modified",
                    "untracked": false, "conflict": false, "binary": false,
                    "old_mode": "100644", "new_mode": "100644",
                    "added": 1, "removed": 1, "partial": false,
                    "symbols": null, "more_symbols": 0,
                    "hunks": [{
                        "symbol": "Reader::open",
                        "lines": [
                            line("context", 6.into(), 6.into(), ""),
                            line("context", 7.into(), 7.into(), "impl Reader {"),
                            line("context", 8.into(), 8.into(), "    fn open(&self) -> usize {"),
                            line("removed", 9.into(), Value::Null, "        1"),
                            line("added", Value::Null, 9.into(), "        2"),
                            line("context", 10.into(), 10.into(), "    }"),
                            line("context", 11.into(), 11.into(), ""),
                            line("context", 12.into(), 12.into(), "    fn close(&self) {"),
                        ],
                    }],
                }],
                "directories": [],
            },
            "truncated": false, "next": null, "error": null,
        })
    );
    let symbols = repo.json(&["--stat"]);
    assert_eq!(symbols["data"]["view"], "overview");
    assert_eq!(
        symbols["data"]["files"][0]["symbols"],
        json!([{
            "change": "changed", "kind": "method", "name": "Reader::open",
            "added": 1, "removed": 1,
            "old": {"start": 8, "end": 10}, "new": {"start": 8, "end": 10},
        }])
    );
}

/// What a user sees of a jj repository: its operations and commits.
fn jj_state(repo: &Repo) -> String {
    let look = |args: &[&str]| {
        let quiet = ["--no-pager", "--ignore-working-copy"];
        repo.run("jj", &[&quiet, args].concat())
    };
    let ids = "--template=commit_id ++ \"\\n\"";
    look(&["op", "log", "--no-graph", "--template=id ++ \"\\n\""])
        + &look(&["log", "--no-graph", "--revisions=all()", ids])
}

#[test]
fn jj_shows_the_working_copy_without_recording_it() {
    let Some(repo) = Repo::jj("jj", "--no-colocate") else {
        return;
    };
    let jj = |args: &[&str]| repo.run("jj", args);
    repo.write("src/a b.rs", OLD);
    repo.write("gone.txt", "x\n");
    repo.write("same.txt", "x\n");
    jj(&["commit", "--message=one"]);
    let before = jj_state(&repo);
    let working_copy = state(&repo.root.join(".jj/working_copy"));

    repo.write("src/a b.rs", NEW);
    fs::remove_file(repo.root.join("gone.txt")).unwrap();
    repo.write("q\"t.txt", "new\n");
    let json = repo.json(&["--stat"]);
    assert_eq!(json["data"]["vcs"], "jj");
    assert_eq!(json["data"]["comparison"], "changes in @, the working copy");
    let expected = [
        ("gone.txt", "deleted", vec![]),
        ("q\"t.txt", "added", vec![]),
        (
            "src/a b.rs",
            "modified",
            vec![
                "changed Reader::open".to_owned(),
                "removed obsolete".to_owned(),
                "added Writer".to_owned(),
            ],
        ),
    ];
    assert_eq!(files(&json), expected);
    // Read again, it sees what was written since.
    repo.write("same.txt", "y\n");
    assert_eq!(repo.json(&[])["data"]["total_files"], 4);
    let open = repo.json(&["src/a b.rs", "open"]);
    assert_eq!(open["data"]["symbol"]["name"], "Reader::open");

    assert_eq!(jj_state(&repo), before);
    assert_eq!(state(&repo.root.join(".jj/working_copy")), working_copy);
}

#[test]
fn jj_revisions_renames_and_conflicts() {
    let Some(repo) = Repo::jj("jj_revisions", "--no-colocate") else {
        return;
    };
    let jj = |args: &[&str]| repo.run("jj", args);
    let content = "some line\n".repeat(20);
    repo.write("a b.txt", &content);
    repo.write("c.txt", "base\n");
    jj(&["commit", "--message=one"]);
    fs::create_dir(repo.root.join("d")).unwrap();
    fs::rename(repo.root.join("a b.txt"), repo.root.join("d/x y.txt")).unwrap();
    repo.write("d/x y.txt", content.clone() + "more\n");
    jj(&["commit", "--message=two"]);

    let output = repo.diff(&["-r", "@-", "--stat"]);
    assert!(
        output.contains(" +1 -0 | d/x y.txt | renamed from a b.txt\n"),
        "{output}"
    );
    assert!(output.ends_with("one file: ard diff -r @- 'd/x y.txt'\n") || cfg!(windows));
    for name in ["../a b.txt", "x y.txt"] {
        let output = repo.diff_in("d", &["-r", "@-", name]);
        assert!(
            output.starts_with("x y.txt | +1 -0 | renamed from ../a b.txt"),
            "{output}"
        );
    }
    assert_eq!(repo.json(&["-r", "@--::@"])["data"]["total_files"], 2);
    assert_eq!(repo.json(&["--from", "@--"])["data"]["total_files"], 1);
    assert_eq!(
        repo.json(&["--from", "@-", "--to", "@--"])["data"]["comparison"],
        "@- to @--"
    );

    // Two changes of one line, and a working copy on top of both.
    jj(&["bookmark", "create", "base", "--revision=@-"]);
    for side in ["left", "right"] {
        jj(&["new", "base", "--message", side]);
        repo.write("c.txt", format!("{side}\n"));
        jj(&["bookmark", "create", side, "--revision=@"]);
    }
    jj(&["new", "left", "right"]);
    assert_eq!(repo.json(&[])["data"]["total_files"], 0);
    let conflict = repo.json(&["--from", "base"]);
    assert_eq!(conflict["data"]["files"][0]["path"], "c.txt");
    assert_eq!(conflict["data"]["files"][0]["conflict"], true);

    let message = repo.error(&["-r", "nope"], 2);
    assert_eq!(message, "error: jj: Revision `nope` doesn't exist\n");
    assert!(
        repo.error(&["--staged"], 2)
            .contains("jj has no staging area")
    );
    assert!(
        repo.error(&["base..@"], 2)
            .contains("give revisions of jj with -r")
    );
}

#[test]
fn a_shared_repository_takes_revisions_of_both() {
    let Some(repo) = Repo::jj("shared", "--colocate") else {
        return;
    };
    let jj = |args: &[&str]| repo.run("jj", args);
    repo.write("a.txt", "1\n");
    jj(&["commit", "--message=one"]);
    repo.write("a.txt", "2\n");
    jj(&["commit", "--message=two"]);
    repo.write("a.txt", "3\n");
    repo.write("new.txt", "x\n");

    let change = |args: &[&str]| {
        let json = repo.json(args);
        let vcs = json["data"]["vcs"].as_str().unwrap().to_owned();
        (vcs, lines(&json).join(" "))
    };
    let of = |vcs: &str, lines: &str| (vcs.to_owned(), lines.to_owned());
    let before = jj_state(&repo);
    assert_eq!(change(&[]), of("git", "-2 +3"));
    assert_eq!(repo.json(&[])["data"]["total_files"], 2);
    assert_eq!(change(&["HEAD~1"]), of("git", "-1 +3"));
    assert_eq!(change(&["-r", "@-"]), of("jj", "-1 +2"));
    assert_eq!(change(&["-r", "@"]), of("jj", "-2 +3"));
    assert_eq!(change(&["--from", "@--"]), of("jj", "-1 +3"));
    assert_eq!(jj_state(&repo), before);
    assert!(
        repo.error(&["@-"], 2)
            .contains("give revisions of jj with -r")
    );

    // After a commit made with git, the plain command goes on working.
    repo.run("git", &["commit", "--quiet", "--all", "--message=side"]);
    repo.write("a.txt", "4\n");
    assert_eq!(change(&[]), of("git", "-3 +4"));
    let message = repo.error(&["-r", "@"], 2);
    assert!(message.contains("run 'jj status' once"), "{message}");
    jj(&["status"]);
    assert_eq!(change(&["-r", "@"]), of("jj", "-3 +4"));

    // Git knows one parent of a merge, and would show the other side as new.
    jj(&["commit", "--message=three"]);
    jj(&["new", "@--", "--message=side"]);
    repo.write("side.txt", "x\n");
    jj(&["new", "@", "description('three*')"]);
    repo.write("on top.txt", "y\n");
    let merge = repo.json(&[]);
    assert_eq!(merge["data"]["vcs"], "jj");
    assert_eq!(files(&merge), [("on top.txt", "added", vec![])]);
}
