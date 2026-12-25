//! Options that are written as for grep, ripgrep, git, head and tail.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::repo::Repo;
use common::{ard, directory, json_error, text};
use serde_json::Value;

fn write(dir: &Path, name: &str, content: &str) {
    let path = dir.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// Exit code, stdout and stderr, without the quotes that differ on Windows.
fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let output = ard(args).current_dir(dir).output().unwrap();
    let plain = |bytes| text(bytes).replace(['"', '\''], "");
    let code = output.status.code().unwrap();
    (code, plain(&output.stdout), plain(&output.stderr))
}

/// Runs a command line that has no quotes.
fn line(dir: &Path, line: &str) -> (i32, String, String) {
    run(dir, &line.split(' ').collect::<Vec<_>>())
}

fn ok(dir: &Path, args: &str) -> String {
    let (code, out, error) = line(dir, args);
    assert_eq!((code, error.as_str()), (0, ""), "{args}");
    out
}

fn project(name: &str) -> PathBuf {
    let dir = directory(name);
    write(
        &dir,
        "a.rs",
        "one\nhit 1\nthree\nfour\nfive\nsix\nHit 2\neight\n",
    );
    write(&dir, "b.py", "xhit hits hit\nhit\n");
    write(&dir, "lib/c.rs", "a hit\n");
    write(&dir, "lib/deep/d.txt", "nothing\n");
    dir
}

#[test]
fn context_can_differ_before_and_after_a_match() {
    let dir = project("habits_context");
    let after = "2 matches in 1 file\na.rs\n\
                 2:\thit 1\n3\tthree\n--\n7:\tHit 2\n8\teight\n";
    for args in [
        "search -A 1 -i hit a.rs",
        "search hit a.rs -iA1",
        "search hit a.rs -i --after-context=1",
        "search hit a.rs -i --after-context 1",
        "search hit a.rs -i -C 5 -A 1 -B 0",
        "search -rniA1 hit a.rs",
    ] {
        assert_eq!(ok(&dir, args), after, "{args}");
    }
    let before = "2 matches in 1 file\na.rs\n\
                  1\tone\n2:\thit 1\n--\n5\tfive\n6\tsix\n7:\tHit 2\n";
    for args in [
        "search hit a.rs -i -B 2",
        "search hit a.rs -iB2",
        "search hit a.rs -i --before-context 2",
        "search hit a.rs -i -B2 -A0 -C3",
    ] {
        assert_eq!(ok(&dir, args), before, "{args}");
    }
    for args in [
        "search hit a.rs -3",
        "search hit a.rs -n3",
        "search hit a.rs --context 3",
    ] {
        assert_eq!(ok(&dir, args), ok(&dir, "search hit a.rs -C 3"), "{args}");
    }
    // Each side of the default of -W can be changed.
    let out = ok(&dir, "search four a.rs -W -A 0");
    assert_eq!(
        out,
        "1 match in 1 file\na.rs\n1\tone\n2\thit 1\n3\tthree\n4:\tfour\n"
    );

    for (args, next) in [
        ("-A 1", "-A 1"),
        ("-B 2 -A 1", "-B 2 -A 1"),
        ("-A 1 -B 1", "-C 1"),
        ("-C 2 -A 0", "-B 2"),
        ("-W -A 1", "-W -A 1"),
    ] {
        let out = ok(&dir, &format!("search hit a.rs -i -m 1 {args}"));
        let expected = match next.strip_prefix("-W") {
            Some(rest) => format!("next: ard search hit a.rs -W -i{rest} -m 1 --skip 1"),
            None => format!("next: ard search hit a.rs -i {next} -m 1 --skip 1"),
        };
        assert_eq!(out.lines().last(), Some(expected.as_str()), "{args}");
    }
}

#[test]
fn a_command_for_grep_gives_the_same_as_one_for_ard() {
    let dir = project("habits_same");
    for (foreign, own) in [
        ("-rn hit .", "hit ."),
        ("-rnHE hit|six", "hit|six"),
        ("-Pn hit", "hit"),
        ("-r --color=always hit", "hit"),
        ("--color never hit", "hit"),
        ("--color hit", "hit"),
        ("hit -h", "hit"),
        ("-snI hit", "hit"),
        ("--no-heading --sort path -j 4 hit", "hit"),
        ("--threads=4 -j2 hit", "hit"),
        ("-inw hit", "hit -i -w"),
        ("-yx hit", "hit -i -x"),
        ("--ignore-case --word-regexp hit", "hit -iw"),
        ("--fixed-strings --line-regexp hit", "hit -Fx"),
        ("--max-count=2 hit", "hit -m 2"),
        ("--files-with-matches hit", "hit -l"),
        ("-i -i hit -C 1 -C 2", "hit -i -C 2"),
        ("--regexp=hit lib", "hit lib"),
        ("-ehit lib", "hit lib"),
        ("-lehit", "hit -l"),
        (r"-G hit\|six", "hit|six"),
        ("-G hit(", r"hit\("),
        ("-S hit", "hit -i"),
        ("-S Hit", "Hit"),
        ("--hidden -u hit", "hit --hidden --no-ignore"),
        ("-uu hit", "hit --hidden --no-ignore"),
        ("-. hit", "hit --hidden"),
        ("-M 100 hit", "hit --max-line-len 100"),
        ("--max-columns=100 hit", "hit --max-line-len 100"),
        ("-d 1 hit", "hit --max-depth 1"),
        ("-d recurse hit", "hit"),
        ("--include=*.rs hit", "hit -g *.rs"),
        ("--include *.rs --include *.py hit", "hit -g *.{rs,py}"),
        ("--exclude=*.rs hit", "hit -g !*.rs"),
        ("--exclude-dir=lib hit", "hit -g !lib"),
        ("--exclude-dir lib/ hit", "hit -g !lib"),
        // Both hold, in either order.
        ("--exclude=a.* --include=*.rs hit", "hit -g *.rs -g !a.*"),
        ("--include=*.rs --exclude=a.* hit", "hit -g *.rs -g !a.*"),
        ("-trust hit", "hit -t rust"),
        ("--type=py hit", "hit -g *.py"),
        ("-Tpy hit", "hit -g !*.py"),
    ] {
        let foreign = line(&dir, &format!("search {foreign}"));
        let own = line(&dir, &format!("search {own}"));
        assert_eq!(foreign, own);
        assert_ne!(own.0, 2, "{own:?}");
    }
    // After `--`, everything is a pattern or a path.
    write(&dir, "dash", "-A 1\n");
    assert!(ok(&dir, "search -- -A").contains("1:\t-A 1"));
    assert!(ok(&dir, "search -e -A").contains("1:\t-A 1"));
}

#[test]
fn several_patterns_are_found_together() {
    let dir = project("habits_patterns");
    let found = |args: &str| -> Vec<String> {
        let out = ok(&dir, &format!("search {args} -N"));
        out.lines().skip(2).map(str::to_owned).collect()
    };
    assert_eq!(found("-e one -e six a.rs"), ["one", "six"]);
    assert_eq!(found("-e (?i)hit -e SIX a.rs"), ["hit 1", "Hit 2"]);
    write(&dir, "e", "a.b\nab\n(\n");
    assert_eq!(found("-F -e a.b -e ( e"), ["a.b", "("]);
    // The next command looks for the same.
    let out = ok(&dir, "search -e one -e six a.rs -m 1");
    let next = out.lines().last().unwrap().strip_prefix("next: ard ");
    assert!(ok(&dir, next.unwrap()).contains("\n6:\tsix\n"), "{out}");
    // A pattern that is no regular expression by itself is not made one.
    let (code, _, error) = line(&dir, "search -w a)(b");
    assert!(
        code == 2 && error.contains("invalid pattern a)(b"),
        "{error}"
    );
}

#[test]
fn words_lines_and_what_does_not_match() {
    let dir = project("habits_words");
    let found = |args: &str| -> Vec<String> {
        let out = ok(&dir, &format!("search {args}"));
        out.lines().skip(2).map(str::to_owned).collect()
    };
    assert_eq!(found("-w hits b.py"), ["1:\txhit hits hit"]);
    assert_eq!(found("-x hit b.py"), ["2:\thit"]);
    assert_eq!(
        found("-v hit a.rs -i -C 1 -m 1")[..2],
        ["1:\tone", "2\thit 1"]
    );
    assert_eq!(found("-v hit a.rs -m 2"), {
        let next = "next: ard search hit a.rs -v -m 2 --skip 2";
        ["1:\tone", "3:\tthree", next]
    });
    assert_eq!(
        ok(&dir, "search -cv hit a.rs"),
        "7 matches in 1 file\na.rs:7\n"
    );
}

#[test]
fn only_what_matches_is_shown() {
    let dir = project("habits_only");
    assert_eq!(
        ok(&dir, "search -o hit"),
        "4 matches in 3 files\na.rs\n2:\thit\nb.py\n1:\thit\n1:\thit\n1:\thit\n2:\thit\n\
         lib/c.rs\n1:\thit\n"
    );
    assert_eq!(
        ok(&dir, "search -oN hit.? b.py"),
        "2 matches in 1 file\nb.py\nhit \nhits\nhit\nhit\n"
    );
    // Context and whole functions do not go with it, not even in `next:`.
    assert_eq!(
        ok(&dir, "search -oW -A 3 hit a.rs -m 1 -i"),
        "match 1 of 2 in 1 file | truncated\na.rs\n2:\thit\n\
         next: ard search hit a.rs -o -i -m 1 --skip 1\n"
    );
    let json = ard(&["--json", "search", "-o", "hit", "b.py"]);
    let output = { json }.current_dir(&dir).output().unwrap();
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    let lines = json["data"]["files"][0]["lines"].as_array().unwrap();
    let columns = lines.iter().map(|line| line["match_col"].as_u64().unwrap());
    assert_eq!(columns.collect::<Vec<_>>(), [2, 6, 11, 1]);
    assert_eq!(json["data"]["matches"], 2);

    // Nothing is lost if a line has more matches than there is room for.
    write(&dir, "long", &"ab".repeat(500));
    let (code, out, _) = line(&dir, "search -o a long --max-chars 100");
    let last = out.lines().last().unwrap();
    assert!(code == 0 && last.starts_with("rest of line 1: ard read long -s 1 --col "));
    let shown = out.matches("1:\ta\n").count();
    assert!(
        last.contains(&format!("--col {} ", 2 * shown + 1)),
        "{shown} {last}"
    );
    assert!(out.starts_with("1 match in 1 file | truncated\n"), "{out}");
    let out = ok(&dir, "search -o a.* long --max-line-len 10");
    assert!(
        out.ends_with(
            "ababababab... [truncated 990 chars]\nrest of line 1: ard read long -s 1 --col 11\n"
        ),
        "{out}"
    );
    let (code, _, error) = line(&dir, "search -ov hit");
    assert!(code == 2 && error.contains("leave out one"), "{error}");
}

#[test]
fn files_without_a_match_and_the_exit_code_alone() {
    let dir = project("habits_files");
    assert_eq!(
        ok(&dir, "search -L [Hh]it"),
        "1 file without a match\nlib/deep/d.txt\n"
    );
    assert_eq!(
        ok(&dir, "search --files-without-match six -m 2"),
        "files 1-2 of 3 without a match | truncated\nb.py\nlib/c.rs\n\
         next: ard search six -L -m 2 --skip 2\n"
    );
    let (code, _, error) = line(&dir, "search -L [a-z]");
    assert_eq!(code, 1);
    assert!(error.starts_with("error: no file without a match for [a-z]"));
    let json = ard(&["search", "-L", "six", "--json"]);
    let output = { json }.current_dir(&dir).output().unwrap();
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["data"]["total_files"], 3);
    assert_eq!(json["data"]["total_matches"], 0);
    assert_eq!(json["data"]["files"][0]["matches"], 0);

    let nothing = || (String::new(), String::new());
    for (args, code) in [
        ("search -q hit", 0),
        ("search -q absent", 1),
        ("search --quiet absent --json", 1),
        ("search -qv . lib/deep", 1),
    ] {
        let (found, out, error) = line(&dir, args);
        assert_eq!((found, (out, error)), (code, nothing()), "{args}");
    }
    assert_eq!(line(&dir, "search -q hit missing").0, 2);
}

/// `a\|b` finds nothing here, which does not show if lines without a match are
/// asked for.
#[test]
fn a_pattern_for_grep_is_never_wrong_without_a_word() {
    let dir = project("habits_negated");
    for (args, command) in [
        (r"-v one\|six a.rs", "ard search one|six a.rs -v"),
        (r"-L one\|six", "ard search one|six -L"),
        (r"-q one\|six", "ard search one|six"),
    ] {
        let (code, out, error) = line(&dir, &format!("search {args}"));
        assert_eq!((code, out.as_str()), (2, ""), "{args}");
        assert!(
            error.contains("a plain | means or") && error.trim_end().ends_with(command),
            "{error}"
        );
        ok(&dir, &command[4..]);
    }
    // It means what it says if it is found, or if it could not mean more.
    write(&dir, "table", "a|b\nc\n");
    assert_eq!(ok(&dir, r"search -vN a\|b table").lines().last(), Some("c"));
    assert_eq!(line(&dir, r"search -q x\|y table").0, 1);
}

#[test]
fn includes_and_excludes_hold_for_what_is_named_as_well() {
    let dir = project("habits_named");
    let found = |args: &str| -> Vec<String> {
        let out = ok(&dir, &format!("search -l {args}"));
        out.lines().skip(1).map(str::to_owned).collect()
    };
    // The shell makes this of `*`.
    assert_eq!(found("hit a.rs b.py lib --include=*.py"), ["b.py"]);
    assert_eq!(
        found("hit a.rs b.py lib --exclude-dir=lib"),
        ["a.rs", "b.py"]
    );
    assert_eq!(found("hit . --exclude-dir=.*").len(), 3);
    let (code, _, error) = line(&dir, "search hit a.rs --include=*.py");
    assert_eq!(code, 1);
    assert!(
        error.contains("leave out all paths that are given"),
        "{error}"
    );
    // A file that is missing is still an error.
    assert_eq!(line(&dir, "search hit none.rs --include=*.py").0, 2);
}

#[test]
fn types_choose_files_by_the_names_of_ripgrep() {
    let dir = project("habits_types");
    let found = |args: &str| -> Vec<String> {
        let out = ok(&dir, &format!("search hit -l {args}"));
        out.lines().skip(1).map(str::to_owned).collect()
    };
    assert_eq!(found("-t rust -t py"), ["a.rs", "b.py", "lib/c.rs"]);
    assert_eq!(found("-T rust"), ["b.py"]);
    // A file has to pass both.
    assert_eq!(found("-t rust -g lib"), ["lib/c.rs"]);
    assert_eq!(found("-t rust -g !lib"), ["a.rs"]);
    let out = ok(&dir, "search hit -l -t rust -T py -g *.* -m 1");
    let next = "next: ard search hit -l -m 1 --skip 1 -t rust -T py -g *.*";
    assert_eq!(out.lines().last(), Some(next));

    let (code, _, error) = line(&dir, "search hit -t go");
    assert_eq!(code, 1);
    assert!(
        error.contains("no file in the directories searched passes -t\nwithout -t, this finds 4"),
        "{error}"
    );
    let (_, _, error) = line(&dir, "search six -t py -g b.*");
    assert!(error.contains("the only file that -g and -t let through"));
    let (code, _, error) = line(&dir, "search hit -t tsx");
    assert_eq!(code, 2);
    assert!(
        error.contains("unknown file type tsx") && error.contains("-g *.tsx"),
        "{error}"
    );
}

#[test]
fn what_does_not_work_is_refused_with_the_command_that_does() {
    let dir = project("habits_refused");
    for (args, command) in [
        ("search --column -n hit lib", "search hit lib"),
        ("search -rbn hit lib", "search hit lib"),
        ("search -U hit lib -A1", "search hit lib -A1"),
        ("search -a hit lib", "search hit lib"),
        ("search -uuu hit lib", "search --no-ignore --hidden hit lib"),
        ("search --replace x hit lib", "search hit lib"),
        ("search --sort=modified hit lib", "search hit lib"),
        ("search --sort modified hit lib", "search hit lib"),
        ("search --count-matches hit lib", "search hit lib"),
        ("search --iglob *.RS hit -c", "search hit -c"),
        ("search --files", "outline"),
        ("search --files lib", "outline lib"),
        ("read a.rs -A", "read a.rs"),
        ("outline -L 2 .", "outline ."),
    ] {
        let (code, out, error) = line(&dir, args);
        assert_eq!((code, out.as_str()), (2, ""), "{args}");
        let found = error.trim_end().rsplit(": ard ").next().unwrap();
        assert_eq!(found, command, "{error}");
        ok(&dir, command);
    }
    let (_, _, error) = line(&dir, "search --column --trim hit");
    assert!(error.contains("no --column: ") && error.contains("no --trim: "));
    assert!(
        error.contains("\nwithout them: ard search hit\n"),
        "{error}"
    );
    let (code, _, error) = line(&dir, "search -f patterns lib");
    assert!(code == 2 && !error.contains("without it"), "{error}");

    let output = ard(&["--json", "search", "--column", "hit"]);
    let error = json_error(&{ output }.current_dir(&dir).output().unwrap(), "usage");
    assert_eq!(error["command"], "search");

    // Neither is there a way to write these patterns.
    for (pattern, command) in [
        ("(?<=x)hit", "grep -rnP (?<=x)hit lib"),
        (r"(h)\1", r"grep -rnP (h)\1 lib"),
    ] {
        let (code, _, error) = line(&dir, &format!("search -P {pattern} lib"));
        assert_eq!(code, 2);
        assert!(
            error.ends_with(&format!("\nGNU grep has it: {command}\n")),
            "{error}"
        );
    }

    // An option that nobody knows is no pattern either.
    let (code, _, error) = line(&dir, "search --nonsense hit");
    assert_eq!(code, 2);
    assert!(error.contains("unexpected argument --nonsense"), "{error}");
    assert!(error.contains("tip: put -- before a pattern"), "{error}");
    assert!(!line(&dir, "log --nonsense").2.contains("tip:"));
    let (code, _, error) = run(&dir, &["search", "hit", "*.rs"]);
    assert_eq!(code, 2);
    assert!(
        error.contains("for a glob, use -g: ard search hit -g *.rs"),
        "{error}"
    );
}

#[test]
fn help_is_there_with_either_option() {
    let dir = project("habits_help");
    for args in ["search -h", "search --help", "search hit --help"] {
        assert!(ok(&dir, args).contains("--after-context"), "{args}");
    }
}

#[cfg(unix)]
#[test]
fn links_are_followed_on_request() {
    let dir = project("habits_links");
    write(&dir, "other/e", "hit\n");
    write(&dir, "tree/f", "hit\n");
    let link = |to: &str, name: &str| std::os::unix::fs::symlink(to, dir.join(name)).unwrap();
    link("../other", "tree/link");
    link("..", "other/up");
    assert_eq!(
        ok(&dir, "search -rl hit tree"),
        "1 match in 1 file\ntree/f\n"
    );
    for option in ["-R", "--follow", "--dereference-recursive"] {
        let out = ok(&dir, &format!("search {option} -l hit tree -m 1"));
        assert!(out.ends_with("next: ard search hit tree -l --follow -m 1 --skip 1\n"));
        let out = ok(&dir, &format!("search {option} -l hit tree"));
        assert!(out.contains("\ntree/link/e\n"), "{out}");
        assert!(!out.contains("could not be read"), "{out}");
    }
}

#[test]
fn files_are_read_as_with_head_tail_and_cat() {
    let dir = project("habits_read");
    for (foreign, own) in [
        ("a.rs -3", "a.rs:1-3"),
        ("-3 a.rs", "a.rs:1-3"),
        ("a.rs -n +6", "a.rs:6-"),
        ("a.rs -n+6", "a.rs:6-"),
        ("-n a.rs", "a.rs"),
        ("a.rs --offset 3 --limit 2", "a.rs:3-4"),
        ("a.rs --start 3 --end 4", "a.rs:3-4"),
        ("a.rs --lines 3-4", "a.rs:3-4"),
        ("a.rs --lines=2", "a.rs:1-2"),
        ("a.rs --line-range 3:4", "a.rs:3-4"),
    ] {
        let foreign = ok(&dir, &format!("read {foreign}"));
        assert_eq!(foreign, ok(&dir, &format!("read {own}")));
    }
    assert_eq!(
        ok(&dir, "read a.rs --tail 2"),
        "a.rs:7-8 of 8\n7\tHit 2\n8\teight\n"
    );
    assert_eq!(ok(&dir, "a.rs --tail 1").lines().count(), 2);
    for args in ["read a.rs b.py --tail 2", "read a.rs:3 --tail 2"] {
        let (code, _, error) = line(&dir, args);
        assert!(
            code == 2 && error.contains("--tail reads the end"),
            "{error}"
        );
    }
}

#[test]
fn history_takes_the_options_of_git() {
    let repo = Repo::git("habits_git");
    let dir = &repo.root;
    repo.write("a.rs", "fn one() {\n    1\n}\n\nfn two() {\n    2\n}\n");
    repo.run("git", &["add", "--all"]);
    repo.run("git", &["commit", "--quiet", "-m", "First"]);
    repo.write("a.rs", "fn one() {\n    1\n}\n\nfn two() {\n    3\n}\n");
    repo.run("git", &["commit", "--quiet", "-am", "Second"]);
    repo.write("a.rs", "fn one() {\n    0\n}\n\nfn two() {\n    3\n}\n");
    fs::create_dir(dir.join("src")).unwrap();
    for (foreign, own) in [
        ("log -1", "log -n 1"),
        ("log --oneline --follow a.rs", "log a.rs"),
        ("log --max-count=1 --no-color", "log -n 1"),
        ("blame -L 2,3 a.rs", "blame a.rs:2-3"),
        ("blame a.rs -L2,+1", "blame a.rs:2"),
        ("blame -L 6 a.rs", "blame a.rs:6-"),
        ("diff --name-only", "diff --stat"),
        ("diff -p --no-color", "diff"),
        // The name before the file can be meant one way only.
        ("log two a.rs", "log a.rs two"),
        ("log HEAD two a.rs", "log HEAD a.rs two"),
        ("blame two a.rs", "blame a.rs two"),
        ("diff one a.rs", "diff a.rs one"),
        ("diff HEAD one ./a.rs", "diff HEAD ./a.rs one"),
    ] {
        assert_eq!(ok(dir, foreign), ok(dir, own), "{foreign}");
    }
    for args in ["log two src", "blame two src", "diff two src"] {
        let (code, _, error) = line(dir, args);
        assert_eq!(code, 2, "{args}");
        assert!(error.trim_end().ends_with("ard symbol src two"), "{error}");
    }
    for (args, command) in [
        ("log --author=me a.rs", "ard log a.rs"),
        ("log -S one", "ard log"),
        ("log -p -2", "ard log -n 2"),
        ("diff -w a.rs", "ard diff a.rs"),
        ("diff -U5", "ard diff"),
    ] {
        let (code, _, error) = line(dir, args);
        assert_eq!(code, 2, "{args}");
        assert!(
            error.trim_end().ends_with(&format!(": {command}")),
            "{error}"
        );
    }
}

#[test]
fn the_names_of_other_programs_lead_to_commands() {
    let dir = project("habits_names");
    for (args, command) in [
        ("grep -rn hit .", "ard search"),
        ("rg hit", "ard search"),
        ("cat a.rs", "ard read"),
        ("ls", "ard outline"),
    ] {
        let (code, _, error) = line(&dir, args);
        assert_eq!(code, 2);
        assert!(
            error.contains(&format!("did you mean {command}?")),
            "{error}"
        );
    }
    // A file of that name is read.
    write(&dir, "grep", "text\n");
    assert!(ok(&dir, "grep").contains("1\ttext"));
}
