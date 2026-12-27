//! Old versions of files, `ard log` and `ard blame` end to end, in repositories
//! of git and jj made for each test.

mod common;

use std::fs;
use std::process::Output;

use common::repo::{Repo, jj_state, state};
use common::{ard, json_error, text};
use serde_json::Value;

impl Repo {
    /// Commits everything on a day of January 2024 and returns the short name.
    fn commit(&self, day: usize, message: &str) -> String {
        self.run("git", &["add", "--all"]);
        let date = format!("--date=2024-01-{day:02}T12:00:00+0900");
        let args = ["commit", "--quiet", "--allow-empty", &date, "-m", message];
        self.run("git", &args);
        self.name_of("HEAD")
    }

    fn name_of(&self, revision: &str) -> String {
        let name = self.run("git", &["rev-parse", "--short", revision]);
        name.trim().to_owned()
    }

    fn output_in(&self, dir: &str, args: &[&str]) -> Output {
        let mut command = ard(args);
        command.current_dir(self.root.join(dir));
        self.isolate(&mut command);
        command.output().unwrap()
    }

    fn ard_in(&self, dir: &str, args: &[&str]) -> String {
        let output = self.output_in(dir, args);
        assert_eq!(text(&output.stderr), "", "{args:?}");
        assert_eq!(output.status.code(), Some(0), "{args:?}");
        text(&output.stdout).to_owned()
    }

    fn ard(&self, args: &[&str]) -> String {
        self.ard_in("", args)
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.ard(&[&["--json"], args].concat())).unwrap()
    }

    /// Message of a call that fails with this exit code.
    fn error_in(&self, dir: &str, args: &[&str], code: i32) -> String {
        let output = self.output_in(dir, args);
        assert_eq!(output.status.code(), Some(code), "{args:?}");
        assert_eq!(text(&output.stdout), "", "{args:?}");
        text(&output.stderr).to_owned()
    }

    fn error(&self, args: &[&str], code: i32) -> String {
        self.error_in("", args, code)
    }

    /// Continues with the command that each result names. Returns the results.
    fn follow(&self, args: &[&str]) -> Vec<Value> {
        let mut results = vec![self.json(args)];
        while let Some(next) = results.last().unwrap()["next"].as_array().cloned() {
            let next: Vec<&str> = next[1..].iter().map(|arg| arg.as_str().unwrap()).collect();
            results.push(self.json(&next));
            assert!(results.len() < 2000, "{next:?}");
        }
        results
    }
}

/// Subjects of the commits in the output of `ard log --json`.
fn subjects(json: &Value) -> Vec<&str> {
    let commits = json["data"]["commits"].as_array().unwrap();
    let subject = |commit: &'_ Value| commit["subject"].as_str().unwrap().len();
    assert!(commits.iter().all(|commit| subject(commit) < 1000));
    commits
        .iter()
        .map(|commit| commit["subject"].as_str().unwrap())
        .collect()
}

/// Start, end and subject of the commit of every range of `ard blame --json`.
fn blamed(json: &Value) -> Vec<(u64, u64, String)> {
    let commits = json["data"]["commits"].as_array().unwrap();
    let subject = |name: &Value| {
        let commit = commits.iter().find(|commit| commit["name"] == *name);
        commit.map_or("-".to_owned(), |commit| {
            commit["subject"].as_str().unwrap().to_owned()
        })
    };
    let ranges = json["data"]["ranges"].as_array().unwrap();
    ranges
        .iter()
        .map(|range| {
            (
                range["start"].as_u64().unwrap(),
                range["end"].as_u64().unwrap(),
                subject(&range["commit"]),
            )
        })
        .collect()
}

const FIRST: &str = "\
struct Reader;

impl Reader {
    fn open(&self) -> usize {
        1
    }

    fn close(&self) {
        drop(self);
    }
}
";

/// Four commits: one makes `src/a.rs`, the second changes `open`, the third
/// renames the file, and the last one changes `close`.
fn four_commits(name: &str) -> (Repo, [String; 4]) {
    let repo = Repo::git(name);
    repo.write("src/a.rs", FIRST);
    repo.write("other.txt", "x\n");
    let one = repo.commit(1, "Add the reader");
    repo.write("src/a.rs", FIRST.replace("  1\n", "  2\n"));
    let two = repo.commit(2, "Open twice\n\nOnce was not enough.");
    repo.run("git", &["mv", "src/a.rs", "src/b.rs"]);
    let three = repo.commit(3, "Rename it");
    let last = FIRST
        .replace("  1\n", "  2\n")
        .replace("drop(self)", "drop(&self)");
    repo.write("src/b.rs", last);
    let four = repo.commit(4, "Close better");
    (repo, [one, two, three, four])
}

#[test]
fn an_old_version_reads_like_a_file_on_disk() {
    let repo = Repo::git("old_version");
    let long = "let value = 1;\n".repeat(100);
    let old = format!("{FIRST}\nfn main() {{\n{long}}}\n");
    repo.write("a.rs", &old);
    repo.write("old.rs", &old);
    repo.commit(1, "one");
    repo.write("a.rs", "fn other() {}\n");
    repo.commit(2, "two");

    let commands: [&[&str]; 7] = [
        &["read", "FILE"],
        &["FILE:3-6,9"],
        &["read", "FILE", "-n", "3", "-N"],
        &["read", "FILE", "--max-chars", "200"],
        &["outline", "FILE"],
        &["symbol", "FILE", "open"],
        &["symbol", "FILE", "main", "--max-chars", "200"],
    ];
    for command in commands {
        for json in [false, true] {
            let with = |file: &str| {
                let args: Vec<String> = command
                    .iter()
                    .map(|arg| arg.replace("FILE", file))
                    .collect();
                let mut args: Vec<&str> = args.iter().map(String::as_str).collect();
                args.extend(json.then_some("--json"));
                repo.ard(&args)
            };
            let expected = with("old.rs").replace("old.rs", "main^:a.rs");
            // Shells on Windows would drop the `^`.
            let version = with("main^:a.rs").replace("\"main^:a.rs\"", "main^:a.rs");
            let version = version.replace("'main^:a.rs'", "main^:a.rs");
            let expected = expected.replace("\"main^:a.rs\"", "main^:a.rs");
            assert_eq!(version, expected, "{command:?}");
        }
    }

    // All of it, with the commands that each part names.
    let parts = repo.follow(&["read", "main~1:a.rs", "--max-chars", "300"]);
    let lines = parts.iter().flat_map(|part| {
        let lines = part["data"]["lines"].as_array().unwrap();
        lines.iter().map(|line| line["text"].as_str().unwrap())
    });
    assert_eq!(lines.collect::<Vec<_>>().join("\n") + "\n", old);

    // Several names, or files, at once.
    let both = repo.ard(&["symbol", "main~1:a.rs", "open", "close"]);
    assert_eq!(
        both,
        repo.ard(&["symbol", "old.rs", "open", "close"])
            .replace("old.rs", "main~1:a.rs")
    );
    let both = repo.ard(&["symbol", "-r", "main~1", "a.rs", "open", "close"]);
    assert!(both.contains("Reader::open") && both.contains("Reader::close"));
    let two = repo.ard(&["outline", "main~1:a.rs", "a.rs"]);
    assert!(
        two.contains("struct Reader") && two.contains("function other"),
        "{two}"
    );
    assert_eq!(
        repo.error(&["symbol", "-r", "main~1", "open"], 2),
        "error: -r needs the name of a file\n"
    );
    assert_eq!(
        repo.error(&["outline", "-r", "main~1"], 2),
        "error: -r needs the name of a file\n"
    );

    // Next to files on disk.
    assert_eq!(
        repo.ard(&["read", "main~1:a.rs:1", "a.rs", "main:a.rs"]),
        "main~1:a.rs:1 of 114\n1\tstruct Reader;\n\
         a.rs:1 of 1\n1\tfn other() {}\n\
         main:a.rs:1 of 1\n1\tfn other() {}\n"
    );
    // With an option instead, as it is in jj.
    assert_eq!(
        repo.ard(&["read", "-r", "main~1", "a.rs:1", "old.rs:1"]),
        "main~1:a.rs:1 of 114\n1\tstruct Reader;\n\
         main~1:old.rs:1 of 114\n1\tstruct Reader;\n"
    );
    let found = repo.ard(&["symbol", "-r", "main~1", "a.rs", "open"]);
    assert!(
        found.starts_with("main~1:a.rs:4-6 | method Reader::open\n"),
        "{found}"
    );
}

#[test]
fn an_old_notebook_is_shown_as_its_cells() {
    let repo = Repo::git("old_notebook");
    let notebook = r##"{
 "cells": [
  {"cell_type": "code", "metadata": {}, "execution_count": 1, "outputs": [],
   "source": ["x = 1\\n", "y = 2"]}
 ],
 "metadata": {},
 "nbformat": 4,
 "nbformat_minor": 5
}
"##;
    repo.write("a.ipynb", notebook);
    repo.write("same.ipynb", notebook);
    repo.commit(1, "one");
    repo.write("a.ipynb", "{}\n");
    let version = repo.ard(&["read", "HEAD:a.ipynb"]);
    assert!(
        version.contains("x = 1") && !version.contains("nbformat"),
        "{version}"
    );
    assert_eq!(
        version.replace("HEAD:a", "same"),
        repo.ard(&["read", "same.ipynb"])
    );
}

#[test]
fn parts_of_old_data_and_documents_are_found() {
    let repo = Repo::git("old_data");
    repo.write(
        "Cargo.lock",
        "[[package]]\nname = \"serde\"\nversion = \"1.0.1\"\n",
    );
    repo.write("ci.yml", "jobs:\n  build:\n    run: make\n");
    repo.write("a.md", "# Guide\n\n## Setup\n\nold\n");
    repo.write("run.sh", "main() {\n  echo old\n}\n");
    repo.commit(1, "Add files");
    for file in ["Cargo.lock", "ci.yml", "a.md", "run.sh"] {
        fs::remove_file(repo.root.join(file)).unwrap();
    }

    for (args, expected) in [
        // Known by its name, which has no extension of its own.
        (
            ["HEAD:Cargo.lock", "serde.version"],
            "HEAD:Cargo.lock:3 | key package[0]::version\n3\tversion = \"1.0.1\"\n",
        ),
        (
            ["HEAD:ci.yml", "build.run"],
            "HEAD:ci.yml:3 | key jobs::build::run\n3\t    run: make\n",
        ),
        (
            ["HEAD:a.md", "Setup"],
            "HEAD:a.md:3-5 | section Setup\n3\t## Setup\n4\t\n5\told\n",
        ),
        (
            ["HEAD:run.sh", "main"],
            "HEAD:run.sh:1-3 | function main\n1\tmain() {\n2\t  echo old\n3\t}\n",
        ),
    ] {
        assert_eq!(repo.ard(&["symbol", args[0], args[1]]), expected);
    }
}

#[test]
fn revisions_can_be_written_as_git_takes_them() {
    let repo = Repo::git("revision_forms");
    repo.write("a.txt", "1\n");
    let one = repo.commit(1, "one: with a colon");
    repo.run("git", &["tag", "-a", "v1.0", "-m", "x"]);
    repo.run("git", &["branch", "topic/x"]);
    repo.write("a.txt", "2\n");
    repo.commit(2, "two");
    repo.write("a.txt", "3\n");
    repo.run("git", &["add", "--all"]);
    repo.write("a.txt", "4\n");
    let first_line = |args: &[&str]| {
        let json = repo.json(args);
        json["data"]["lines"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    for (version, expected) in [
        (one.as_str(), "1"),
        ("v1.0", "1"),
        ("topic/x", "1"),
        ("HEAD^{commit}", "2"),
        ("HEAD@{1}", "1"),
        ("@", "2"),
        ("", "3"),
    ] {
        let file = format!("{version}:a.txt");
        assert_eq!(first_line(&["read", &file]), expected, "{file}");
    }
    assert_eq!(first_line(&["read", ":0:a.txt"]), "3");
    // Its colon would not be told from the one before the file.
    assert_eq!(first_line(&["read", "-r", ":/with a", "a.txt"]), "1");
    assert_eq!(first_line(&["read", "a.txt"]), "4");
}

#[test]
fn a_place_in_an_old_version_can_have_a_column() {
    let (repo, _) = four_commits("history_column");
    let of = |args: &[&str]| repo.ard(args);
    assert_eq!(
        of(&["read", "HEAD~1:src/b.rs:4:5"]),
        of(&["read", "HEAD~1:src/b.rs:4"])
    );
    let whole = of(&["symbol", "HEAD~1:src/b.rs:4:5"]);
    assert!(whole.starts_with("HEAD~1:src/b.rs:"), "{whole}");
    assert_eq!(of(&["symbol", "-r", "HEAD~1", "src/b.rs:4"]), whole);
    // A file can be called by a number, and then only the last one is a line.
    repo.write("20", "one\ntwo\n");
    repo.commit(5, "Number");
    assert_eq!(of(&["read", "HEAD:20:2"]), "HEAD:20:2 of 2\n2\ttwo\n");
}

#[test]
#[cfg(unix)]
fn a_file_with_a_colon_in_its_name_wins() {
    let repo = Repo::git("colon");
    repo.write("a.rs", "old\n");
    repo.write("x:y.txt", "with a colon\n");
    repo.commit(1, "one");
    repo.write("HEAD:a.rs", "on disk\n");
    assert_eq!(repo.ard(&["HEAD:a.rs"]), "HEAD:a.rs:1 of 1\n1\ton disk\n");
    fs::remove_file(repo.root.join("HEAD:a.rs")).unwrap();
    assert_eq!(repo.ard(&["HEAD:a.rs"]), "HEAD:a.rs:1 of 1\n1\told\n");
    assert_eq!(
        repo.ard(&["HEAD:x:y.txt"]),
        "HEAD:x:y.txt:1 of 1\n1\twith a colon\n"
    );
}

#[test]
fn a_path_starts_in_the_current_directory_or_at_the_root() {
    let repo = Repo::git("version_paths");
    repo.write("top.txt", "top\n");
    repo.write("both.txt", "both at the root\n");
    repo.write("src/both.txt", "both in src\n");
    repo.write("src/in.txt", "in\n");
    repo.commit(1, "one");
    for (file, expected) in [
        ("in.txt", "in"),
        ("./in.txt", "in"),
        ("src/in.txt", "in"),
        ("top.txt", "top"),
        ("../top.txt", "top"),
        ("./both.txt", "both in src"),
        ("../both.txt", "both at the root"),
    ] {
        let file = format!("HEAD:{file}");
        assert_eq!(
            repo.ard_in("src", &["read", &file]),
            format!("{file}:1 of 1\n1\t{expected}\n")
        );
    }
    let message = repo.error_in("src", &["read", "HEAD:both.txt"], 2);
    assert_eq!(
        message,
        "error: 'HEAD:both.txt' is both 'HEAD:./both.txt', from the current directory, and \
         'HEAD:../both.txt', from the root; write one of these\n"
    );
    // An option leaves the path as every other one.
    let option = repo.ard_in("src", &["read", "-r", "HEAD", "both.txt"]);
    assert_eq!(option, "HEAD:./both.txt:1 of 1\n1\tboth in src\n");
}

#[test]
fn a_version_that_cannot_be_read_says_why() {
    let repo = Repo::git("no_version");
    repo.write("src/a.rs", "x\n");
    repo.write("binary", b"a\0b");
    repo.write(
        "latin.txt",
        b"caf\xe9 cr\xe8me br\xfbl\xe9e\r\nd\xe9j\xe0 vu\r\n",
    );
    repo.commit(1, "one");
    for (args, expected) in [
        (["read", "HEAD:src"], "it is a directory in HEAD"),
        (["read", "HEAD:"], "it is a directory in HEAD"),
        (
            ["read", "HEAD:src/b.rs"],
            "cannot read 'HEAD:src/b.rs': there is no such file in HEAD; 'ard log src/b.rs' \
             shows whether it was renamed or deleted",
        ),
        (["read", "nope:src/a.rs"], "; 'nope' is no revision of git"),
        (["read", "HEAD:binary"], "'HEAD:binary' is a binary file"),
        (
            ["outline", "HEAD:latin.txt"],
            "use 'ard read HEAD:latin.txt'",
        ),
        (["blame", "HEAD:binary"], "'HEAD:binary' is a binary file"),
        (["read", ":src/b.rs"], "no such file in the staging area"),
    ] {
        let message = repo.error(&args, 2);
        assert!(message.contains(expected), "{args:?}: {message}");
    }
    // The same guess and line ends as for the file itself.
    let version = repo.ard(&["read", "HEAD:latin.txt"]);
    assert_eq!(
        version.replace("HEAD:", ""),
        repo.ard(&["read", "latin.txt"])
    );
    assert!(version.contains("(guessed)") && !version.contains('\r'));
    let json = json_error(&repo.output_in("", &["read", "x:y", "--json"]), "io");
    assert_eq!(json["command"], "read");
}

#[test]
#[cfg(unix)]
fn links_lead_to_files_of_the_same_revision() {
    use std::os::unix::fs::symlink;
    let repo = Repo::git("version_links");
    repo.write("d/a.txt", "one\n");
    for (target, link) in [
        ("d/a.txt", "link"),
        ("d", "dir"),
        ("/etc/x", "out"),
        ("n", "gone"),
    ] {
        symlink(target, repo.root.join(link)).unwrap();
    }
    repo.commit(1, "one");
    repo.write("d/a.txt", "two\n");
    repo.commit(2, "two");
    for link in ["link", "dir/a.txt"] {
        let file = format!("HEAD^:{link}:1");
        assert!(repo.ard(&["read", &file]).ends_with("\n1\tone\n"));
    }
    let message = repo.error(&["read", "HEAD:out"], 2);
    assert!(message.contains("a symbolic link to '/etc/x', outside of HEAD"));
    let message = repo.error(&["read", "HEAD:gone"], 2);
    assert!(
        message.contains("something that does not exist there"),
        "{message}"
    );
    assert_eq!(
        blamed(&repo.json(&["blame", "link"])),
        [(1, 1, "two".to_owned())]
    );
}

#[test]
fn submodules_have_a_history_of_their_own() {
    let inner = Repo::git("submodule_inner");
    inner.write("a.txt", "x\n");
    let commit = inner.commit(1, "Inside");
    let repo = Repo::git("submodule_outer");
    let url = inner.root.to_str().unwrap().replace('\\', "/");
    let args = [
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "--quiet",
        &url,
        "sub",
    ];
    repo.run("git", &args);
    repo.commit(1, "Add the submodule");
    let message = repo.error(&["read", "HEAD:sub/a.txt"], 2);
    assert!(
        message.contains(&format!(
            "'sub' is a submodule; to read it: ard -C sub read {commit}"
        )),
        "{message}"
    );
    assert!(message.ends_with(":a.txt\n"), "{message}");
    assert!(
        repo.error(&["read", "HEAD:sub"], 2)
            .contains("it is a submodule, at commit ")
    );
    for command in ["log", "blame"] {
        let output = repo.ard(&[command, "sub/a.txt"]);
        assert!(output.contains(" 2024-01-01 Inside"), "{output}");
    }
    assert_eq!(subjects(&repo.json(&["log", "sub"])), ["Add the submodule"]);
    let log = repo.ard_in("sub", &["log", "a.txt"]);
    assert!(log.ends_with("2024-01-01 Inside | added\n"), "{log}");
}

#[test]
fn the_log_has_one_line_for_each_commit() {
    let (repo, [one, two, three, four]) = four_commits("log");
    let all = format!(
        "HEAD | 4 commits\n{four} 2024-01-04 Close better\n{three} 2024-01-03 Rename it\n\
         {two} 2024-01-02 Open twice\n{one} 2024-01-01 Add the reader\n"
    );
    assert_eq!(repo.ard(&["log"]), all);
    // Of a file, also under its older name.
    let expected = format!(
        "src/b.rs | 4 commits\n{four} 2024-01-04 Close better\n\
         {three} 2024-01-03 Rename it | renamed from src/a.rs\n\
         {two} 2024-01-02 Open twice\n{one} 2024-01-01 Add the reader | added\n"
    );
    assert_eq!(repo.ard(&["log", "src/b.rs"]), expected);
    let gone = repo.ard(&["log", "src/a.rs"]);
    assert_eq!(
        gone,
        format!(
            "src/a.rs | 3 commits\n{three} 2024-01-03 Rename it | deleted\n\
             {two} 2024-01-02 Open twice\n{one} 2024-01-01 Add the reader | added\n"
        )
    );
    assert_eq!(
        repo.json(&["log", "src"])["data"]["commits"][3]["path"],
        Value::Null
    );
    assert_eq!(subjects(&repo.json(&["log", "src"])).len(), 4);
    assert_eq!(
        subjects(&repo.json(&["log", "other.txt"])),
        ["Add the reader"]
    );

    // Of a function: only what touched its lines.
    assert_eq!(
        repo.ard(&["log", "src/b.rs", "open"]),
        format!(
            "src/b.rs | method Reader::open | then called src/a.rs | 2 commits\n\
             {two} 2024-01-02 Open twice\n{one} 2024-01-01 Add the reader | added\n"
        )
    );
    assert_eq!(
        subjects(&repo.json(&["log", "src/b.rs", "Reader::close"])),
        ["Close better", "Add the reader"]
    );
    // Paths are those of the current directory.
    let expected = format!("b.rs | 1 commit\n{four} 2024-01-04 Close better\n");
    assert_eq!(
        repo.ard_in("src", &["log", "HEAD^..", "b.rs"]),
        expected.replace("rs |", "rs | in HEAD^.. |")
    );

    let range = format!("{one}..{three}");
    assert_eq!(
        subjects(&repo.json(&["log", &range])),
        ["Rename it", "Open twice"]
    );
    assert_eq!(subjects(&repo.json(&["log", &two, "src/a.rs"])).len(), 2);
    assert_eq!(
        subjects(&repo.json(&["log", &two, "src/a.rs", "close"])).len(),
        1
    );
    assert_eq!(
        repo.ard(&["log", "HEAD..HEAD"]),
        "HEAD..HEAD | no commits\n"
    );
}

#[test]
fn a_long_log_goes_on_with_the_next_command() {
    let repo = Repo::git("log_pages");
    for day in 1..=25 {
        repo.write("a b.txt", format!("{day}\n"));
        if day == 10 {
            repo.run("git", &["add", "--all"]);
            repo.run("git", &["mv", "a b.txt", "c.txt"]);
            fs::write(repo.root.join("c.txt"), "9\n").unwrap();
        }
        if day >= 10 {
            let _ = fs::remove_file(repo.root.join("a b.txt"));
            if day > 10 {
                repo.write("c.txt", format!("{day}\n"));
            }
        }
        repo.commit(day, &format!("Day {day}"));
    }
    let first = repo.ard(&["log"]);
    assert!(
        first.starts_with("HEAD | commits 1-20 | truncated\n"),
        "{first}"
    );
    assert!(
        first.ends_with("Day 6\nnext: ard log --skip 20\n"),
        "{first}"
    );
    assert_eq!(repo.ard(&["log", "--skip", "20"]).lines().count(), 6);
    for args in [
        &["log", "-n", "4", "--", "c.txt"][..],
        &["log", "--max-chars", "100", "c.txt"],
        &["log", "--full", "--max-chars", "100", "HEAD", "c.txt"],
    ] {
        let parts = repo.follow(args);
        let days: Vec<&str> = parts.iter().flat_map(subjects).collect();
        let expected: Vec<String> = (1..=25).rev().map(|day| format!("Day {day}")).collect();
        assert_eq!(days, expected, "{args:?}");
        assert!(parts.len() > 5);
    }
    // The first line of a later page tells the older name.
    let later = repo.ard(&["log", "c.txt", "--skip", "16"]);
    assert!(
        later.starts_with("c.txt | then called a b.txt | commits 17-25\n"),
        "{later}"
    );
    assert_eq!(
        repo.error(&["log", "--skip", "25"], 2),
        "error: cannot skip 25: there are no more commits\n"
    );
}

#[test]
fn whole_messages_come_without_addresses() {
    let repo = Repo::git("log_full");
    repo.write("a.txt", "1\n");
    let message = "Subject on\ntwo lines\n\nBody with \u{1b}[31mcolor and <tag@x>.\n\n\
                   Signed-off-by: Ann B <ann@example.com>\nCo-authored-by: Zoë <z@example.com>";
    let one = repo.commit(1, message);
    repo.run(
        "git",
        &["commit", "--allow-empty", "--allow-empty-message", "-m", ""],
    );
    let two = repo.name_of("HEAD");
    let output = repo.ard(&["log", "--full"]);
    let (first, rest) = output.split_once("\n--\n").unwrap();
    assert!(
        first.starts_with(&format!("HEAD | 2 commits\n{two} ")),
        "{first}"
    );
    assert_eq!(
        rest,
        format!(
            "{one} 2024-01-01 Test\nSubject on\ntwo lines\n\n\
             Body with \\u{{1b}}[31mcolor and <tag@x>.\n\n\
             Signed-off-by: Ann B\nCo-authored-by: Zoë\n"
        )
    );
    let short = repo.ard(&["log"]);
    assert!(short.contains("(no description)\n"), "{short}");
    assert!(short.ends_with(" Subject on two lines\n"), "{short}");
    for args in [
        &["log", "--json"][..],
        &["log", "--full", "--json"],
        &["blame", "a.txt", "--json"],
    ] {
        let output = repo.ard(args);
        assert!(!output.contains("example.com"), "{output}");
    }

    // One message that is longer than the budget.
    let cut = repo.json(&["log", "--full", "--skip", "1", "--max-chars", "60"]);
    let entry = &cut["data"]["commits"][0];
    assert_eq!(entry["message"], "Subject on\ntwo lines\n");
    assert!(entry["truncated_chars"].as_u64().unwrap() > 50);
    let next: Vec<&str> = cut["next"].as_array().unwrap()[1..]
        .iter()
        .map(|arg| arg.as_str().unwrap())
        .collect();
    let whole = repo.json(&next);
    assert_eq!(whole["truncated"], false);
    let whole = whole["data"]["commits"][0]["message"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(whole.ends_with("Co-authored-by: Zoë"), "{whole}");
}

#[test]
fn a_log_that_cannot_be_made_says_why() {
    let repo = Repo::git("no_log");
    assert_eq!(repo.ard(&["log"]), "HEAD | no commits\n");
    repo.write("a.rs", FIRST);
    assert_eq!(repo.ard(&["log", "a.rs"]), "a.rs | no commits\n");
    assert_eq!(
        repo.error(&["log", "a.rs", "open"], 2),
        "error: there are no commits yet\n"
    );
    repo.commit(1, "one");
    repo.write("new.txt", "x\n");
    assert_eq!(repo.ard(&["log", "new.txt"]), "new.txt | no commits\n");
    repo.run("git", &["branch", "new.txt"]);
    for (args, expected) in [
        (
            &["log", "nope.rs"][..],
            "'nope.rs' does not exist, and no commit has it",
        ),
        (
            &["log", "new.txt"],
            "'new.txt' is both a revision and a file; for the file, use 'ard log -- new.txt'",
        ),
        (&["log", "HEAD:a.rs"], "write 'ard log HEAD a.rs'"),
        (&["log", "-r", "HEAD"], "-r takes revisions of jj"),
        (&["log", "a.rs", "open", "x"], "unexpected argument 'x'"),
        (
            &["log", ".", "open"],
            "a name can only be looked for in a file",
        ),
    ] {
        let message = repo.error(args, 2);
        assert!(message.contains(expected), "{args:?}: {message}");
    }
    assert_eq!(
        repo.ard(&["log", "--", "new.txt"]),
        "new.txt | no commits\n"
    );
    assert_eq!(
        repo.error(&["log", "HEAD", "a.rs", "opn"], 1),
        "error: no symbol 'opn' in 'HEAD:a.rs'\nsimilar: Reader::open\n\
         all symbols: ard outline HEAD:a.rs\n"
    );
}

#[test]
fn one_of_several_symbols_is_selected_by_a_line() {
    let repo = Repo::git("history_choices");
    repo.write(
        "a.rs",
        "mod a {\n    fn f() {}\n}\nmod b {\n    fn f() {}\n}\n",
    );
    repo.commit(1, "one");
    for command in ["log", "blame"] {
        let message = repo.error(&[command, "a.rs", "f"], 3);
        assert!(
            message.starts_with("error: 'f' is the name of 2 symbols"),
            "{message}"
        );
        let select = format!("select one: ard {command} a.rs f --line 2\n");
        assert!(message.ends_with(&select), "{message}");
        assert!(
            repo.ard(&[command, "a.rs", "f", "--line", "5"])
                .contains("b::f")
        );
        let output = repo.output_in("", &[command, "a.rs", "f", "--json"]);
        let json: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(json["command"], command);
        assert_eq!(json["data"]["candidates"].as_array().unwrap().len(), 2);
    }
}

#[test]
fn blame_names_a_commit_once_for_lines_in_a_row() {
    let (repo, [one, two, _, four]) = four_commits("blame");
    let whole = format!(
        "src/b.rs:1-11 of 11\n1-4\t{one} 2024-01-01 Add the reader | then in src/a.rs\n\
         5\t{two} 2024-01-02 Open twice | then in src/a.rs\n6-8\t{one}\n\
         9\t{four} 2024-01-04 Close better\n10-11\t{one}\n"
    );
    assert_eq!(repo.ard(&["blame", "src/b.rs"]), whole);
    assert_eq!(
        repo.ard(&["blame", "src/b.rs", "open"]),
        format!(
            "src/b.rs:4-6 of 11 | method Reader::open\n\
             4\t{one} 2024-01-01 Add the reader | then in src/a.rs\n\
             5\t{two} 2024-01-02 Open twice | then in src/a.rs\n6\t{one}\n"
        )
    );
    assert_eq!(
        repo.ard_in("src", &["blame", "b.rs:9-20,1"]),
        format!(
            "b.rs | 2 ranges of 11 lines\n\
             1\t{one} 2024-01-01 Add the reader | then in a.rs\n\
             9\t{four} 2024-01-04 Close better\n10-11\t{one}\n"
        )
    );
    // Before a commit.
    let before = format!("{two}^:src/a.rs:5");
    assert_eq!(
        repo.ard(&["blame", &before]),
        format!("{two}^:src/a.rs:5 of 11\n5\t{one} 2024-01-01 Add the reader\n")
    );
    let option = repo.ard(&["blame", "-r", &one, "src/a.rs:5"]);
    assert!(
        option.starts_with(&format!("{one}:src/a.rs:5 of 11\n")),
        "{option}"
    );

    // What is not committed has no commit.
    let content = fs::read_to_string(repo.root.join("src/b.rs")).unwrap();
    repo.write("src/b.rs", format!("// new\n{content}"));
    let json = repo.json(&["blame", "src/b.rs:1-2"]);
    let expected = [(1, 1, "-".to_owned()), (2, 2, "Add the reader".to_owned())];
    assert_eq!(blamed(&json), expected);
    assert_eq!(json["data"]["ranges"][1]["path"], "src/a.rs");
    assert_eq!(json["data"]["ranges"][1]["start_then"], 1);
    let text = repo.ard(&["blame", "src/b.rs:1"]);
    assert_eq!(text, "src/b.rs:1 of 12\n1\tnot committed yet\n");
}

#[test]
fn a_long_blame_goes_on_with_the_next_command() {
    let repo = Repo::git("blame_pages");
    let lines = |odd: &str| -> String {
        let line = |n| {
            if n % 2 == 1 {
                format!("{odd}{n}\n")
            } else {
                format!("{n}\n")
            }
        };
        (1..=60).map(line).collect()
    };
    repo.write("a b.txt", lines("old"));
    repo.commit(1, "one");
    repo.write("a b.txt", lines("new"));
    repo.commit(2, "two");
    let parts = repo.follow(&["blame", "a b.txt:1-10,21-", "--max-chars", "120"]);
    let ranges: Vec<_> = parts.iter().flat_map(blamed).collect();
    let expected: Vec<(u64, u64, String)> = (1..=10)
        .chain(21..=60)
        .map(|n| (n, n, if n % 2 == 1 { "two" } else { "one" }.to_owned()))
        .collect();
    assert_eq!(ranges, expected);
    assert!(parts.len() > 3);

    repo.write("empty.txt", "");
    repo.write("untracked.txt", "x\n");
    repo.run("git", &["add", "empty.txt"]);
    assert_eq!(
        repo.ard(&["blame", "empty.txt"]),
        "empty.txt | empty file\n"
    );
    for (args, expected) in [
        (
            &["blame", "untracked.txt"][..],
            "'untracked.txt' is not in the last commit",
        ),
        (
            &["blame", "a b.txt:61"],
            "start line 61 is past the end of 'a b.txt', which has 60 lines",
        ),
        (&["blame", "nope.txt"], "cannot read 'nope.txt'"),
        (
            &["blame", "a b.txt", "--line", "3"],
            "--line selects one of several symbols",
        ),
        (&["blame", "a b.txt:3", "x"], "give either lines or a name"),
    ] {
        let message = repo.error(args, 2);
        assert!(message.contains(expected), "{args:?}: {message}");
    }
}

#[test]
fn merges_are_listed_and_followed() {
    let repo = Repo::git("history_merge");
    repo.write("a.txt", "1\n2\n3\n4\n5\n6\n7\n8\n9\n");
    repo.commit(1, "base");
    repo.run("git", &["checkout", "--quiet", "-b", "side"]);
    repo.write("a.txt", "side\n2\n3\n4\n5\n6\n7\n8\n9\n");
    repo.commit(2, "side");
    repo.run("git", &["checkout", "--quiet", "main"]);
    repo.write("a.txt", "1\n2\n3\n4\n5\n6\n7\n8\nmain\n");
    repo.commit(3, "main");
    repo.run(
        "git",
        &["merge", "--quiet", "--no-ff", "-m", "Merge side", "side"],
    );
    let json = repo.json(&["log"]);
    assert_eq!(json["data"]["commits"][0]["subject"], "Merge side");
    assert_eq!(json["data"]["commits"][0]["parents"], 2);
    assert_eq!(subjects(&json).len(), 4);
    let expected = [(1, 1, "side"), (2, 8, "base"), (9, 9, "main")];
    let expected = expected.map(|(start, end, subject)| (start, end, subject.to_owned()));
    assert_eq!(blamed(&repo.json(&["blame", "a.txt"])), expected);
    assert_eq!(
        repo.ard(&["read", "HEAD^2:a.txt:9"]).lines().last(),
        Some("9\t9")
    );
}

#[test]
fn a_shallow_clone_says_where_its_history_ends() {
    let (origin, [_, _, three, four]) = four_commits("shallow_origin");
    let repo = Repo::empty("shallow");
    let url = format!(
        "file://{}",
        origin.root.to_str().unwrap().replace('\\', "/")
    );
    let url = url
        .replace("file://C", "file:///C")
        .replace("file://D", "file:///D");
    repo.run("git", &["clone", "--quiet", "--depth=2", &url, "."]);
    let (three, four) = (&three, &four);
    assert_eq!(
        repo.ard(&["log"]),
        format!(
            "HEAD | 2 commits\n{four} 2024-01-04 Close better\n\
             {three} 2024-01-03 Rename it | older ones are not in this shallow clone\n"
        )
    );
    let older = "or an older one, which this shallow clone does not have";
    let log = repo.ard(&["log", "src/b.rs"]);
    assert!(log.ends_with(&format!("Rename it | {older}\n")), "{log}");
    let blame = repo.ard(&["blame", "src/b.rs"]);
    assert!(
        blame.contains(&format!("\n1-8\t{three} 2024-01-03 Rename it | {older}\n")),
        "{blame}"
    );
    assert_eq!(repo.json(&["log"])["data"]["commits"][1]["shallow"], true);
}

/// Everything here that asks git or jj.
const COMMANDS: [&[&str]; 8] = [
    &["log"],
    &["log", "--full"],
    &["log", "src/b.rs"],
    &["log", "src/b.rs", "open"],
    &["blame", "src/b.rs"],
    &["blame", "HEAD^:src/b.rs", "open"],
    &["read", "HEAD^:src/b.rs"],
    &["symbol", "HEAD^:src/b.rs", "close"],
];

#[test]
fn settings_of_the_user_do_not_change_the_history() {
    let (repo, [one, ..]) = four_commits("history_settings");
    let plain = COMMANDS.map(|args| repo.ard(args));
    repo.write(
        "ignored-revisions",
        format!("{}\n", repo.run("git", &["rev-parse", &one]).trim()),
    );
    repo.write(".gitattributes", "*.rs diff=shout\n");
    for (name, value) in [
        ("diff.shout.textconv", "false"),
        ("diff.shout.command", "false"),
        ("diff.external", "false"),
        ("diff.noprefix", "true"),
        ("diff.mnemonicPrefix", "true"),
        ("diff.algorithm", "patience"),
        ("diff.renames", "false"),
        ("diff.context", "0"),
        ("log.showSignature", "true"),
        ("log.date", "relative"),
        ("log.decorate", "full"),
        ("log.diffMerges", "separate"),
        ("format.pretty", "raw"),
        ("core.abbrev", "20"),
        ("core.quotePath", "true"),
        ("core.pager", "false"),
        ("color.ui", "always"),
        ("i18n.logOutputEncoding", "ISO-8859-1"),
        ("blame.ignoreRevsFile", "ignored-revisions"),
        ("blame.showEmail", "true"),
        ("blame.date", "relative"),
        ("blame.coloring", "highlightRecent"),
    ] {
        repo.run("git", &["config", name, value]);
        for (args, plain) in COMMANDS.iter().zip(&plain) {
            assert_eq!(&repo.ard(args), plain, "{name}: {args:?}");
        }
    }
}

#[test]
fn asking_about_the_history_writes_nothing() {
    let (repo, _) = four_commits("history_untouched");
    // Git would refresh its index for a file that only looks changed.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    repo.write("other.txt", "x\n");
    let before = state(&repo.root);
    for args in COMMANDS {
        repo.ard(args);
    }
    assert_eq!(state(&repo.root), before);
}

#[test]
fn jj_history_has_the_names_of_changes() {
    let Some(repo) = Repo::jj("jj_history", "--no-colocate") else {
        return;
    };
    let jj = |args: &[&str]| repo.run("jj", args);
    repo.write("src/a.rs", FIRST);
    repo.write("c.txt", "base\n");
    jj(&["commit", "--message=Add the reader"]);
    repo.write("src/a.rs", FIRST.replace("  1\n", "  2\n"));
    jj(&[
        "commit",
        "--message=Open twice\n\nOnce was not enough.\n\nX: Y <y@z>",
    ]);
    fs::rename(repo.root.join("src/a.rs"), repo.root.join("src/b \"q\".rs")).ok();
    // Windows allows no quotes in a name.
    let file = if cfg!(windows) {
        "src/b.rs"
    } else {
        "src/b \"q\".rs"
    };
    if cfg!(windows) {
        fs::rename(repo.root.join("src/a.rs"), repo.root.join(file)).unwrap();
    }
    jj(&["commit", "--message=Rename it"]);
    let name = |revision: &str| {
        jj(&[
            "log",
            "--no-graph",
            "-r",
            revision,
            "-T",
            "change_id.shortest(8)",
        ])
    };
    let [one, two, three] = ["@---", "@--", "@-"].map(name);
    let before = jj_state(&repo);
    let content = fs::read_to_string(repo.root.join(file)).unwrap();
    repo.write(file, content + "// new\n");

    let log = repo.ard(&["log"]);
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines.len(), 5, "{log}");
    assert_eq!(lines[0], "::@ | 4 commits");
    assert!(lines[1].starts_with("@ "), "{log}");
    assert!(
        lines[1].ends_with(" (no description) | not recorded yet"),
        "{log}"
    );
    assert!(lines[2].starts_with(&three) && lines[2].ends_with(" Rename it"));

    let all = ["", "Rename it", "Open twice", "Add the reader"];
    let json = repo.json(&["log", file]);
    assert_eq!(subjects(&json), all);
    assert_eq!(json["data"]["commits"][1]["old_path"], "src/a.rs");
    assert_eq!(json["data"]["commits"][2]["path"], "src/a.rs");
    assert_eq!(json["data"]["commits"][3]["status"], "added");
    let parts = repo.follow(&["log", file, "-n", "1"]);
    assert_eq!(parts.iter().flat_map(subjects).collect::<Vec<_>>(), all);
    assert_eq!(
        subjects(&repo.json(&["log", "-r", "@--::@-", file])),
        all[1..3]
    );
    assert_eq!(subjects(&repo.json(&["log", "src/a.rs"])), all[1..]);
    assert_eq!(subjects(&repo.json(&["log", "c.txt"])), all[3..]);
    assert_eq!(subjects(&repo.json(&["log", file, "open"])), all[2..]);
    assert_eq!(
        subjects(&repo.json(&["log", "-r", "@--::", file, "open"])),
        all[2..3]
    );
    let full = repo.ard(&["log", "--full", "-r", "@--"]);
    assert!(
        full.ends_with(" Test\nOpen twice\n\nOnce was not enough.\n\nX: Y\n"),
        "{full}"
    );

    let expected = [
        (1, 4, "Add the reader"),
        (5, 5, "Open twice"),
        (6, 11, "Add the reader"),
        (12, 12, ""),
    ];
    let expected = expected.map(|(start, end, subject)| (start, end, subject.to_owned()));
    let json = repo.json(&["blame", file]);
    assert_eq!(blamed(&json), expected);
    assert_eq!(json["data"]["vcs"], "jj");
    assert_eq!(json["data"]["ranges"][0]["commit"], one.as_str());
    assert_eq!(json["data"]["ranges"][3]["commit"], "@");
    assert_eq!(
        blamed(&repo.json(&["blame", "-r", "@-", file])),
        expected[..3]
    );

    // Files as they were, by option and by name.
    let old = repo.ard(&["read", "-r", "@---", "src/a.rs:5", "c.txt"]);
    let expected = format!("{one}:src/a.rs:5 of 11\n5\t        1\n{one}:c.txt:1 of 1\n1\tbase\n");
    assert_eq!(old, expected);
    let by_name = repo.ard(&["read", &format!("{two}:src/a.rs:5")]);
    assert_eq!(by_name, format!("{two}:src/a.rs:5 of 11\n5\t        2\n"));
    assert!(
        repo.ard(&["symbol", "-r", "@--", "src/a.rs", "open"])
            .contains("        2\n")
    );
    // The working copy is the file itself.
    assert_eq!(repo.json(&["read", "-r", "@", file])["data"]["path"], file);

    for (args, expected) in [
        (
            &["read", "-r", "nope", file][..],
            "Revision `nope` doesn't exist",
        ),
        (
            &["read", "-r", "::@", file],
            "'::@' stands for 5 revisions of jj",
        ),
        (&["read", "nope:src/a.rs"], "'nope' is no revision of jj"),
        (
            &["read", "@-:src/a.rs"],
            "there is no such file in @-; 'ard log src/a.rs' shows",
        ),
        (&["log", "@-"], "give revisions of jj with -r"),
    ] {
        let message = repo.error(args, 2);
        assert!(message.contains(expected), "{args:?}: {message}");
    }
    assert_eq!(jj_state(&repo), before);
}

/// The change and the commit of a revision, as `ard log` has them.
fn names(repo: &Repo, revision: &str) -> [String; 2] {
    ["change_id.shortest(8)", "commit_id.short(12)"].map(|template| {
        let args = ["--ignore-working-copy", "log", "--no-graph", "-r"];
        repo.run("jj", &[&args[..], &[revision, "-T", template]].concat())
    })
}

#[test]
fn jj_commits_are_told_with_their_changes() {
    for option in ["--colocate", "--no-colocate"] {
        let Some(repo) = Repo::jj(&format!("jj_commit_ids{option}"), option) else {
            return;
        };
        let jj = |args: &[&str]| repo.run("jj", args);
        repo.write("a.rs", "fn a() {\n    1;\n}\n");
        jj(&["commit", "--message=one"]);
        repo.write("a.rs", "fn a() {\n    2;\n}\n");
        jj(&["commit", "--message=two"]);
        let [change, commit] = names(&repo, "@-");
        let [_, working_copy] = names(&repo, "@");
        let told = format!("{change} {commit} ");

        for args in [
            &["log", "-r", "::@"][..],
            &["log", "-r", "::@", "a.rs"],
            &["log", "-r", "::@", "a.rs", "a"],
            &["log", "--full", "-r", "@-"],
        ] {
            let log = repo.ard(args);
            assert_eq!(log.matches(&told).count(), 1, "{args:?}: {log}");
        }
        let blame = repo.ard(&["blame", "-r", "@-", "a.rs"]);
        // In a repository of both, a file is blamed by git where it can be, and
        // jj adds what it calls the commit.
        let by_git = format!("{change} {} ", &commit[..7]);
        let is_shared = option == "--colocate";
        let expected = if is_shared { &by_git } else { &told };
        assert_eq!(blame.matches(expected).count(), 1, "{blame}");
        if is_shared {
            for args in [
                &["log"][..],
                &["log", "a.rs"],
                &["log", "a.rs", "a"],
                &["log", "HEAD~1..HEAD"],
                &["log", "--full"],
                &["blame", "a.rs"],
            ] {
                let shown = repo.ard(args);
                assert_eq!(shown.matches(&by_git).count(), 1, "{args:?}: {shown}");
            }
            let json = repo.json(&["log"]);
            let first = &json["data"]["commits"][0];
            assert_eq!(first["change"], change.as_str());
            assert_eq!(first["name"], commit[..7]);
        }
        // Either name can be used again.
        for name in [&change, &commit] {
            let old = repo.ard(&["read", &format!("{name}:a.rs:2")]);
            assert!(old.ends_with("2\t    2;\n"), "{old}");
        }

        // The working copy has a commit once jj has recorded it.
        let log = repo.ard(&["log", "-r", "@"]);
        assert!(log.contains(&format!("\n@ {working_copy} ")), "{log}");
        assert_eq!(
            repo.json(&["log", "-r", "@"])["data"]["commits"][0]["recorded"],
            true
        );
        let before = jj_state(&repo);
        repo.write("a.rs", "fn a() {\n    3;\n}\n");
        let log = repo.ard(&["log", "-r", "::@", "a.rs"]);
        let first = log.lines().nth(1).unwrap();
        assert!(
            first.starts_with("@ 20") && first.ends_with(" (no description) | not recorded yet"),
            "{log}"
        );
        assert!(log.contains(&told), "{log}");
        let json = repo.json(&["log", "-r", "::@"]);
        let recorded = json["data"]["commits"].as_array().unwrap();
        let recorded: Vec<_> = recorded.iter().map(|one| &one["recorded"]).collect();
        assert_eq!(recorded, [false, true, true]);

        // Or it is taken as jj has it.
        let all = state(&repo.root);
        let log = repo.ard(&["log", "--ignore-working-copy", "-r", "::@", "-n", "1"]);
        assert!(log.contains(&format!("\n@ {working_copy} ")), "{log}");
        assert!(
            log.ends_with("next: ard log --skip 1 -n 1 --ignore-working-copy -r ::@\n"),
            "{log}"
        );
        for args in [
            &["log", "--ignore-working-copy", "-r", "::@", "a.rs"][..],
            &["log", "--ignore-working-copy", "-r", "::@", "a.rs", "a"],
        ] {
            assert_eq!(subjects(&repo.json(args)), ["two", "one"], "{args:?}");
        }
        assert!(state(&repo.root) == all, "something was written");
        assert_eq!(jj_state(&repo), before);
    }
}

#[test]
fn jj_changes_with_several_commits_are_named_by_commit() {
    let Some(repo) = Repo::jj("jj_divergent", "--no-colocate") else {
        return;
    };
    let jj = |args: &[&str]| repo.run("jj", args);
    jj(&["commit", "--message=one"]);
    let operation = jj(&["op", "log", "--no-graph", "-n1", "-T", "id.short()"]);
    jj(&["describe", "@-", "--message=left"]);
    let at = format!("--at-operation={operation}");
    jj(&[&at, "describe", "@-", "--message=right"]);
    for side in ["left", "right"] {
        let revset = format!("description(substring:{side})");
        let [_, commit] = names(&repo, &revset);
        let log = repo.ard(&["log", "-r", &revset]);
        let line = log.lines().nth(1).unwrap();
        assert!(line.starts_with(&format!("{commit} 20")), "{log}");
        assert!(line.ends_with(side), "{log}");
    }
}

#[test]
fn jj_history_can_be_read_before_jj_takes_in_a_commit_of_git() {
    let Some(repo) = Repo::jj("jj_stale", "--colocate") else {
        return;
    };
    let jj = |args: &[&str]| repo.run("jj", args);
    repo.write("a.txt", "a\n");
    jj(&["commit", "--message=one"]);
    jj(&["bookmark", "create", "main", "--revision=@-"]);
    repo.write("a.txt", "b\n");
    repo.run("git", &["commit", "--quiet", "--all", "--message=two"]);

    // jj has not seen the last commit, so it has no name for it.
    let [change, _] = names(&repo, "main");
    let all = state(&repo.root);
    let log = repo.ard(&["log"]);
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(lines.len(), 3, "{log}");
    assert_eq!(lines[1].split(' ').nth(2), Some("two"), "{log}");
    assert!(lines[2].starts_with(&format!("{change} ")), "{log}");
    let json = repo.json(&["log"]);
    assert_eq!(json["data"]["commits"][0]["change"], Value::Null);
    assert!(state(&repo.root) == all, "something was written");

    let message = repo.error(&["log", "-r", "main"], 2);
    assert!(message.contains("run 'jj status' once"), "{message}");
    assert!(message.contains("with --ignore-working-copy"), "{message}");
    let json = repo.json(&["log", "-r", "main", "--ignore-working-copy"]);
    assert_eq!(subjects(&json), ["one"]);
    // There is no such option for other commands.
    let message = repo.error(&["read", "-r", "main", "a.txt"], 2);
    assert!(!message.contains("--ignore-working-copy"), "{message}");
}

#[test]
fn jj_reads_conflicts_and_shared_repositories() {
    let Some(repo) = Repo::jj("jj_shared_history", "--colocate") else {
        return;
    };
    let jj = |args: &[&str]| repo.run("jj", args);
    repo.write("c.txt", "base\n");
    jj(&["commit", "--message=base"]);
    jj(&["bookmark", "create", "base", "--revision=@-"]);
    for side in ["left", "right"] {
        jj(&["new", "base", "--message", side]);
        repo.write("c.txt", format!("{side}\n"));
        jj(&["bookmark", "create", side, "--revision=@"]);
    }
    jj(&["new", "left", "right", "--message=both"]);
    jj(&["new"]);

    // git answers, unless jj is asked for, or alone knows the revision.
    assert_eq!(repo.json(&["log", "left"])["data"]["vcs"], "git");
    assert_eq!(subjects(&repo.json(&["log", "left"])), ["left", "base"]);
    let json = repo.json(&["log", "-r", "left | right", "c.txt"]);
    assert_eq!(json["data"]["vcs"], "jj");
    assert_eq!(subjects(&json).len(), 2);
    for args in [
        &["read", "left:c.txt"][..],
        &["read", "-r", "left", "c.txt"],
    ] {
        let json = repo.json(args);
        assert_eq!(json["data"]["lines"][0]["text"], "left", "{args:?}");
    }
    let message = repo.error(&["read", "left@:c.txt"], 2);
    assert!(
        message.contains("; 'left@' is no revision of git or jj"),
        "{message}"
    );
    let parent = repo.json(&["read", "left-:c.txt"]);
    assert_eq!(parent["data"]["lines"][0]["text"], "base");
    let conflict = repo.ard(&["read", "-r", "@-", "c.txt"]);
    assert!(
        conflict.contains("<<<<<<<") && conflict.contains("right"),
        "{conflict}"
    );
    let message = repo.error(&["blame", "-r", "@-", "c.txt"], 2);
    assert!(message.contains("has a conflict there"), "{message}");
    let message = repo.error(&["read", "@:c.txt"], 2);
    assert!(
        message.contains("'@' is HEAD in git and the working copy in jj"),
        "{message}"
    );
}
