//! Code of other repositories than the one that `ard` is called in: by whole
//! paths, with `-C`, and with names for directories.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::repo::{Repo, jj_state, state};
use common::{ard, directory, json_error, text};
use serde_json::Value;

fn source(name: &str, number: usize) -> String {
    format!("fn of_{name}() {{\n    {number}\n}}\n")
}

/// Two commits and a change on top of them.
fn git(test: &str, name: &str) -> Repo {
    let repo = Repo::git(&format!("elsewhere_{test}/{name}"));
    fill(&repo, name);
    repo
}

fn fill(repo: &Repo, name: &str) {
    let commit = |message: &str| {
        repo.run("git", &["add", "--all"]);
        repo.run("git", &["commit", "--quiet", "-m", message]);
    };
    repo.write("src/a.rs", source(name, 1));
    repo.write("gone.txt", "it was here\n");
    commit(&format!("First of {name}"));
    repo.write("src/a.rs", source(name, 2));
    fs::remove_file(repo.root.join("gone.txt")).unwrap();
    commit(&format!("Second of {name}"));
    repo.write("src/a.rs", source(name, 3));
}

struct Caller<'a> {
    repo: &'a Repo,
    dir: PathBuf,
    env: Vec<(&'a str, String)>,
}

impl<'a> Caller<'a> {
    fn at(repo: &'a Repo, dir: impl Into<PathBuf>) -> Self {
        Self {
            repo,
            dir: dir.into(),
            env: Vec::new(),
        }
    }

    fn with(mut self, name: &'a str, value: impl Into<String>) -> Self {
        self.env.push((name, value.into()));
        self
    }

    /// In a session of its own, with a folder for its names.
    fn in_session(self, folder: &Path, session: &str) -> Self {
        let folder = folder.to_str().unwrap();
        ["TMPDIR", "TMP", "TEMP"]
            .into_iter()
            .fold(self, |caller, name| caller.with(name, folder))
            .with("ASH_SESSION", session)
    }

    fn output(&self, args: &[&str]) -> Output {
        let mut command = ard(args);
        self.prepare(&mut command);
        command.output().unwrap()
    }

    fn prepare(&self, command: &mut Command) {
        self.repo.isolate(command);
        command.current_dir(&self.dir);
        command.envs(self.env.iter().map(|(name, value)| (name, value)));
    }

    fn ard(&self, args: &[&str]) -> String {
        let output = self.output(args);
        assert_eq!(text(&output.stderr), "", "{args:?}");
        assert_eq!(output.status.code(), Some(0), "{args:?}");
        text(&output.stdout).to_owned()
    }

    fn error(&self, args: &[&str]) -> String {
        let output = self.output(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert_eq!(text(&output.stdout), "", "{args:?}");
        text(&output.stderr).to_owned()
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.ard(&[&["--json"], args].concat())).unwrap()
    }

    /// Runs the command that the output ends with, from the same place.
    fn follow(&self, output: &str, label: &str) -> String {
        let line = output.lines().find_map(|line| line.strip_prefix(label));
        let command = line.unwrap_or_else(|| panic!("no {label} in {output}"));
        let args: Vec<&str> = command.split(' ').collect();
        let args: Vec<&str> = args.iter().map(|arg| arg.trim_matches('\'')).collect();
        assert_eq!(args[0], "ard", "{command}");
        self.ard(&args[1..])
    }
}

fn whole(repo: &Repo, name: &str) -> String {
    let path = repo.root.join(name).components().collect::<PathBuf>();
    path.to_str().unwrap().to_owned()
}

#[test]
fn a_whole_path_leads_to_the_repository_that_holds_the_file() {
    let (here, web) = (git("whole", "here"), git("whole", "web"));
    let (file, gone) = (whole(&web, "src/a.rs"), whole(&web, "gone.txt"));
    let top = whole(&web, "");
    let caller = Caller::at(&here, here.root.join("src"));

    let output = caller.ard(&["diff", &file]);
    assert!(output.starts_with(&format!("{file} | +1 -1 | uncommitted changes\n")));
    assert!(output.contains("@@ function of_web\n"), "{output}");
    let output = caller.ard(&["diff", "HEAD~1", "HEAD", &file, "of_web"]);
    assert!(output.contains("2-\t    1\n2+\t    2\n"), "{output}");
    let output = caller.ard(&["diff", &top, "--stat"]);
    assert!(output.contains(&format!("| {file} | of_web\n")), "{output}");
    let next = caller.follow(&output, "one symbol: ");
    assert!(next.contains("2-\t    2\n2+\t    3\n"), "{next}");

    for args in [
        &["log", &file][..],
        &["log", &top],
        &["log", &file, "of_web"],
    ] {
        let output = caller.ard(args);
        assert!(output.contains(" Second of web\n"), "{output}");
        assert!(output.contains(" First of web"), "{output}");
    }
    let output = caller.ard(&["log", &file, "-n", "1"]);
    let next = caller.follow(&output, "next: ");
    assert!(next.contains(" First of web | added\n"), "{next}");
    // It is only known from the history.
    let output = caller.ard(&["log", &gone]);
    assert!(output.contains(" Second of web | deleted\n"), "{output}");

    let output = caller.ard(&["blame", &format!("{file}:1-2")]);
    assert!(
        output.starts_with(&format!("{file}:1-2 of 3\n1\t")),
        "{output}"
    );
    assert!(output.ends_with(" First of web\n2\tnot committed yet\n"));
    let output = caller.ard(&["blame", &format!("HEAD:{file}"), "of_web"]);
    assert!(output.contains(" Second of web\n"), "{output}");

    // Each version is one of its own repository.
    let old = format!("HEAD~1:{file}");
    let output = caller.ard(&["read", &old, "HEAD:./a.rs", &format!("HEAD~1:{gone}")]);
    let expected = [
        format!("{old}:1-3 of 3\n1\tfn of_web() {{\n2\t    1\n3\t}}\n"),
        "HEAD:./a.rs:1-3 of 3\n1\tfn of_here() {\n2\t    2\n3\t}\n".to_owned(),
        format!("HEAD~1:{gone}:1 of 1\n1\tit was here\n"),
    ];
    assert_eq!(output, expected.concat());
    let output = caller.ard(&["read", &old, "--max-chars", "20"]);
    assert!(caller.follow(&output, "next: ").contains("2\t    1\n"));
    assert_eq!(
        caller.ard(&["read", "-r", "HEAD~1", &file]),
        caller.ard(&["read", &old])
    );
    assert!(caller.ard(&["outline", &old]).contains("of_web"));
    assert_eq!(caller.json(&["log", &file])["data"]["path"], *file);
}

#[test]
fn a_relative_path_leads_there_too() {
    let (here, _web) = (git("relative", "here"), git("relative", "web"));
    let caller = Caller::at(&here, here.root.join("src"));
    let output = caller.ard(&["diff", "../../web", "--stat"]);
    assert!(
        output.contains("| ../../web/src/a.rs | of_web\n"),
        "{output}"
    );
    assert!(caller.follow(&output, "one file: ").contains("+\t    3\n"));
    let output = caller.ard(&["read", "HEAD:../../web/src/a.rs:1"]);
    assert_eq!(output, "HEAD:../../web/src/a.rs:1 of 3\n1\tfn of_web() {\n");

    // Above both of them, where there is no repository.
    let above = std::env::temp_dir().join(format!("ard-above-{}", std::process::id()));
    fs::create_dir_all(&above).unwrap();
    let web = Repo {
        root: above.join("web"),
    };
    fs::create_dir(&web.root).unwrap();
    web.run("git", &["init", "--quiet"]);
    fill(&web, "web");
    let caller = Caller::at(&here, &above);
    assert!(
        caller
            .ard(&["diff", "web"])
            .contains("\nweb/src/a.rs | +1 -1\n")
    );
    assert!(caller.ard(&["log", "web/gone.txt"]).contains("| deleted\n"));
    let output = caller.ard(&["blame", "HEAD:web/src/a.rs"]);
    assert!(output.contains("Second of web\n"), "{output}");
    let lone = above.join("a.rs");
    for args in [&["diff"][..], &["log", lone.to_str().unwrap()]] {
        let error = caller.error(args);
        assert!(
            error.contains("is not in a git or jj repository"),
            "{error}"
        );
    }
    fs::remove_dir_all(&above).unwrap();
}

#[test]
fn a_repository_inside_of_another_is_told_apart() {
    let (main, lib) = (git("inside", "main"), git("inside", "lib"));
    let url = lib.root.to_str().unwrap();
    let allow = "protocol.file.allow=always";
    main.run(
        "git",
        &["-c", allow, "submodule", "--quiet", "add", url, "sub"],
    );
    main.run("git", &["commit", "--quiet", "-m", "Add it"]);
    main.run("git", &["worktree", "add", "--quiet", "trees/side"]);
    let nested = Repo {
        root: main.root.join("nested"),
    };
    fs::create_dir(&nested.root).unwrap();
    nested.run("git", &["init", "--quiet"]);
    fill(&nested, "nested");
    main.write("sub/src/a.rs", source("lib", 4));
    main.write("trees/side/src/a.rs", source("main", 5));
    let caller = Caller::at(&main, &main.root);

    for (path, number) in [("sub", 4), ("trees/side", 5), ("nested", 3)] {
        for path in [format!("{path}/src/a.rs"), whole(&main, path) + "/src/a.rs"] {
            let output = caller.ard(&["diff", &path]);
            assert!(output.starts_with(&format!("{path} | +1 -1")), "{output}");
            assert!(output.contains(&format!("+\t    {number}\n")), "{output}");
            let output = caller.ard(&["blame", &path]);
            assert!(output.contains("2\tnot committed yet\n"), "{output}");
        }
    }
    let output = caller.ard(&["log", "sub/src/a.rs"]);
    assert!(output.contains(" Second of lib\n"), "{output}");
    let output = caller.ard(&["diff", "nested"]);
    assert!(output.contains("\nnested/src/a.rs | +1 -1\n"), "{output}");
    // The submodule itself belongs to the outer one.
    let output = caller.ard(&["log", "sub"]);
    assert!(output.ends_with(" Add it\n") && !output.contains("lib"));

    // As in git, a relative path in a revision is one of this repository.
    for (path, name) in [
        ("sub", "sub' is a submodule"),
        ("nested", "a repository of its own"),
    ] {
        let error = caller.error(&["read", &format!("HEAD:{path}/src/a.rs")]);
        assert!(error.contains(name), "{error}");
        let command = error.trim_end().rsplit_once("to read it: ").unwrap().1;
        let output = caller.follow(command, "");
        assert!(output.contains(":src/a.rs:1-3 of 3\n1\tfn of_"));
        let version = format!("HEAD:{}/src/a.rs", whole(&main, path));
        assert!(caller.ard(&["read", &version]).contains("2\t    2\n"));
    }
}

#[cfg(unix)]
#[test]
fn a_link_to_a_repository_is_another_name_for_it() {
    let (here, web) = (git("link", "here"), git("link", "web"));
    let link = here.root.with_file_name("link");
    let _ = fs::remove_file(&link);
    std::os::unix::fs::symlink(&web.root, &link).unwrap();
    std::os::unix::fs::symlink(web.root.join("src/a.rs"), here.root.join("b.rs")).unwrap();
    let caller = Caller::at(&here, &here.root);
    let file = link.join("src/a.rs");
    let output = caller.ard(&["log", file.to_str().unwrap()]);
    assert!(output.contains(" Second of web\n"), "{output}");
    let output = caller.ard(&["blame", "b.rs"]);
    assert!(output.contains(" First of web\n"), "{output}");
}

#[test]
fn variables_of_git_do_not_reach_other_repositories() {
    let (here, web) = (git("variables", "here"), git("variables", "web"));
    web.run("git", &["add", "--all"]);
    // As in a hook.
    let caller = Caller::at(&here, &here.root)
        .with("GIT_DIR", ".git")
        .with("GIT_INDEX_FILE", whole(&here, ".git/index"));
    let (top, file) = (whole(&web, ""), whole(&web, "src/a.rs"));
    assert!(caller.ard(&["log"]).contains(" Second of here\n"));
    assert!(caller.ard(&["log", &top]).contains(" Second of web\n"));
    assert!(
        caller
            .ard(&["diff", "--staged", &file])
            .contains("+\t    3\n")
    );
    for args in [&["log"][..], &["diff", "--staged"]] {
        let output = caller.ard(&[&["-C", &top], args].concat());
        assert!(output.contains("of web") || output.contains("of_web"));
    }
    let output = caller.ard(&["read", &format!("HEAD:{file}:1"), "HEAD:src/a.rs:1"]);
    assert!(output.contains("of_web") && output.contains("of_here"));
}

#[test]
fn jj_is_asked_in_its_own_repository() {
    let here = git("jj", "here");
    for option in ["--no-colocate", "--colocate"] {
        let Some(web) = Repo::jj(&format!("elsewhere_jj/web{option}"), option) else {
            return;
        };
        web.write("src/a.rs", source("web", 1));
        web.write("gone.txt", "it was here\n");
        web.run("jj", &["commit", "-m", "First of web"]);
        web.write("src/a.rs", source("web", 2));
        fs::remove_file(web.root.join("gone.txt")).unwrap();
        web.run("jj", &["commit", "-m", "Second of web"]);
        web.write("src/a.rs", source("web", 3));
        let before = jj_state(&web);
        let (file, gone) = (whole(&web, "src/a.rs"), whole(&web, "gone.txt"));
        let caller = Caller::at(&here, &here.root);

        let output = caller.ard(&["diff", &file]);
        assert!(output.contains("2-\t    2\n2+\t    3\n"), "{output}");
        let output = caller.ard(&["diff", "-r", "@-", &file]);
        assert!(output.contains("2-\t    1\n2+\t    2\n"), "{output}");
        assert!(
            caller
                .ard(&["log", &file])
                .contains(" First of web | added\n")
        );
        assert!(caller.ard(&["log", &gone]).contains(" | deleted\n"));
        let output = caller.ard(&["read", "-r", "@--", &file, &gone]);
        assert!(output.contains("2\t    1\n") && output.contains("it was here"));
        assert!(output.contains(&format!(":{file}:1-3 of 3\n")), "{output}");
        let output = caller.ard(&["blame", "-r", "@-", &file]);
        assert!(output.contains(" Second of web\n"), "{output}");
        let top = whole(&web, "");
        let output = caller.ard(&["-C", &top, "log", "-r", "@-", "src/a.rs"]);
        assert!(output.contains(" Second of web\n"), "{output}");
        // From there to a repository of git.
        let back = Caller::at(&here, &web.root);
        let output = back.ard(&["log", &whole(&here, "src/a.rs")]);
        assert!(output.contains(" Second of here\n"), "{output}");
        assert_eq!(jj_state(&web), before);
        if option == "--colocate" {
            web.run("git", &["commit", "--quiet", "--all", "-m", "By git"]);
            let error = caller.error(&["diff", "-r", "@", &file]);
            assert!(error.contains("run 'jj -R "), "{error}");
            let command = error.split('\'').nth(1).unwrap();
            here.run("jj", &command.split(' ').skip(1).collect::<Vec<_>>());
            caller.ard(&["diff", "-r", "@", &file]);
        }
    }
}

#[test]
fn a_revision_of_the_wrong_repository_is_no_name() {
    let (here, web) = (git("wrong", "here"), git("wrong", "web"));
    here.run("git", &["branch", "topic"]);
    web.run("git", &["checkout", "--quiet", "--", "."]);
    let caller = Caller::at(&here, &here.root);
    let output = caller.output(&["diff", "topic", &whole(&web, "src/a.rs")]);
    assert_eq!(output.status.code(), Some(1));
    let error = text(&output.stderr);
    assert!(
        error.contains("has no changes, and no symbol 'topic'"),
        "{error}"
    );
    assert!(error.contains("no revision either"), "{error}");
    let output = caller.ard(&["diff", &whole(&web, "src/a.rs"), "of_web"]);
    assert!(output.contains("| no changes"), "{output}");
}

#[test]
fn a_command_goes_to_another_directory_and_so_does_what_it_prints() {
    let (here, web) = (git("option", "here"), git("option", "web"));
    web.write("long.txt", "a line\n".repeat(99));
    let caller = Caller::at(&here, here.root.join("src"));
    let there = Caller::at(&here, &web.root);
    for args in [
        &["diff"][..],
        &["log"],
        &["read", "src/a.rs", "HEAD:src/a.rs"],
        &["blame", "src/a.rs"],
        &["outline"],
        &["symbol", "of_web"],
        &["search", "of_", "-C", "1"],
        &["src/a.rs"],
    ] {
        let expected = there.ard(args);
        for go in [
            &["-C", "../../web"][..],
            &["-C../../web"],
            &["-C", "../..", "-C", "web"],
        ] {
            assert_eq!(caller.ard(&[go, args].concat()), expected, "{args:?}");
        }
        let go = ["--max-line-len", "300", "-C", "../../web"];
        assert_eq!(caller.ard(&[&go, args].concat()), expected);
    }
    for args in [
        &["log", "-n", "1"][..],
        &["read", "long.txt", "--max-chars", "50"],
        &["search", "line", "-m", "1", "--max-chars", "50"],
        &["diff", "long.txt", "--max-chars", "50"],
    ] {
        let output = caller.ard(&[&["-C", "../../web"], args].concat());
        assert!(output.contains("next: ard -C ../../web "), "{output}");
        let next = caller.follow(&output, "next: ");
        let expected = there.follow(&there.ard(args), "next: ");
        let first = |text: &str| text.lines().nth(1).map(str::to_owned);
        assert_eq!(first(&next), first(&expected));
        let json = caller.json(&[&["-C", "../../web"], args].concat());
        let next = json["next"].as_array().unwrap();
        assert_eq!(next[..3], ["ard", "-C", "../../web"]);
    }
}

#[test]
fn the_option_for_a_directory_comes_first() {
    let here = git("place", "here");
    let caller = Caller::at(&here, &here.root);
    let error = caller.error(&["diff", "-C", "src"]);
    let tip = "tip: -C DIR comes before the command, as in 'ard -C DIR ";
    assert!(error.contains(&format!("{tip}diff'")), "{error}");
    let error = caller.error(&["search", "x", "-C", "src"]);
    assert!(error.contains(&format!("{tip}search'")), "{error}");
    let error = caller.error(&["-C", "nowhere", "diff"]);
    assert!(
        error.starts_with("error: cannot go to 'nowhere': "),
        "{error}"
    );
    json_error(&caller.output(&["-C", "nowhere", "diff", "--json"]), "io");
    let json = json_error(&caller.output(&["--json", "-C"]), "usage");
    assert!(
        json["error"]["message"]
            .as_str()
            .unwrap()
            .contains("needs a directory")
    );
}

/// Keeps out an `ash` of the developer.
fn path_without_ash() -> String {
    let path = std::env::var_os("PATH").unwrap();
    let dirs = std::env::split_paths(&path).filter(|dir| !dir.join("ash").exists());
    let path = std::env::join_paths(dirs).unwrap();
    path.into_string().unwrap()
}

#[test]
fn a_name_stands_for_its_directory() {
    let (here, web) = (git("names", "here"), git("names", "web"));
    let folder = directory("elsewhere_names");
    let caller = Caller::at(&here, &here.root)
        .in_session(&folder, "one")
        .with("PATH", path_without_ash());
    let real = web.root.canonicalize().unwrap();
    let dir = real.to_str().unwrap();
    assert!(caller.ard(&["bind"]).starts_with("no names yet; "));
    assert_eq!(
        caller.ard(&["bind", "web", "../web"]),
        format!("bound @web {dir}\n")
    );
    // Once more is fine, and `@` is how it is used.
    assert_eq!(
        caller.ard(&["bind", "@web", dir]),
        format!("bound @web {dir}\n")
    );
    assert_eq!(caller.ard(&["bind"]), format!("@web {dir}\n"));
    let json = caller.json(&["bind"]);
    assert_eq!(json["data"]["names"][0]["name"], "web");
    assert_eq!(json["data"]["names"][0]["dir"], dir);
    assert_eq!(json["data"]["names"][0]["in_ash"], false);

    // Before the command.
    let there = Caller::at(&here, &web.root);
    for args in [&["diff"][..], &["log"], &["search", "of_"], &["src/a.rs"]] {
        assert_eq!(caller.ard(&[&["@web"], args].concat()), there.ard(args));
        assert_eq!(
            caller.ard(&[&["-C", "@web"], args].concat()),
            there.ard(args)
        );
    }
    assert!(
        caller
            .ard(&["-C", "@web/src", "read", "a.rs"])
            .contains("of_web")
    );
    let output = caller.ard(&["@web", "log", "-n", "1"]);
    assert!(output.contains("\nnext: ard @web log "), "{output}");
    assert!(caller.follow(&output, "next: ").contains(" First of web"));

    // In a path, also of several repositories at once.
    let output = caller.ard(&[
        "read",
        "@web/src/a.rs:1",
        "src/a.rs:1",
        "HEAD~1:@web/gone.txt",
    ]);
    let expected = format!(
        "{dir}/src/a.rs:1 of 3\n1\tfn of_web() {{\nsrc/a.rs:1 of 3\n1\tfn of_here() {{\n\
         HEAD~1:{dir}/gone.txt:1 of 1\n1\tit was here\n"
    );
    assert_eq!(output, expected);
    let output = caller.ard(&["search", "of_", "@web", "src"]);
    assert!(output.starts_with("2 matches in 2 files\n"), "{output}");
    for args in [
        &["diff", "@web/src/a.rs"][..],
        &["diff", "HEAD~1", "@web", "--stat"],
        &["log", "--", "@web/src/a.rs", "of_web"],
        &["blame", "@web/src/a.rs", "of_web"],
        &["outline", "@web"],
        &["symbol", "@web", "of_web"],
        &["symbol", "of_web", "@web"],
    ] {
        assert!(caller.ard(args).contains("web"), "{args:?}");
    }

    // A session has its own names.
    let other = Caller::at(&here, &here.root)
        .in_session(&folder, "two")
        .with("PATH", path_without_ash());
    assert!(other.ard(&["bind"]).starts_with("no names yet; "));
    let error = other.error(&["@web", "diff"]);
    assert!(
        error.contains("no directory has the name 'web'; to give"),
        "{error}"
    );
    let error = caller.error(&["read", "@wbe/src/a.rs"]);
    assert!(error.contains("the name 'wbe'; there is web; "), "{error}");

    // One that is taken stays.
    let error = caller.error(&["bind", "web", "."]);
    assert!(
        error.contains(&format!("already the name of '{dir}'")),
        "{error}"
    );
    assert_eq!(caller.ard(&["bind"]), format!("@web {dir}\n"));
    caller.ard(&["bind", "--force", "web", "src"]);
    assert!(caller.ard(&["@web", "read", "a.rs"]).contains("of_here"));
    caller.ard(&["unbind", "web"]);
    assert!(
        caller
            .error(&["unbind", "web"])
            .contains("no directory has the name")
    );

    for name in ["Web", "12", "a/b", "-x", "all", ""] {
        assert_eq!(
            caller.output(&["bind", "--", name, "."]).status.code(),
            Some(2)
        );
    }
    assert!(
        caller
            .error(&["bind", "web", "nowhere"])
            .contains("'nowhere'")
    );
    assert!(
        caller
            .error(&["bind", "web", "src/a.rs"])
            .contains("not a directory")
    );
    let lost = here.root.join("lost");
    fs::create_dir(&lost).unwrap();
    caller.ard(&["bind", "lost", "lost"]);
    fs::remove_dir(&lost).unwrap();
    assert!(caller.error(&["@lost", "diff"]).contains("which is gone"));
}

#[test]
fn a_name_can_stand_before_a_line() {
    let (here, _web) = (git("lines", "here"), git("lines", "web"));
    let folder = directory("elsewhere_lines_session");
    let caller = Caller::at(&here, &here.root)
        .in_session(&folder, "lines")
        .with("PATH", path_without_ash());
    caller.ard(&["bind", "web", "../web"]);
    for args in [
        &["symbol", "@web/src/a.rs:2:5"][..],
        &["symbol", "HEAD:@web/src/a.rs:2:5"],
        &["@web", "symbol", "src/a.rs:2"],
    ] {
        let out = caller.ard(args);
        assert!(out.contains(" | function of_web\n"), "{args:?}: {out}");
    }
    let both = caller.ard(&["symbol", "src/a.rs:2", "@web/src/a.rs:2:5"]);
    let found = ["here", "web"].map(|name| both.find(&format!("| function of_{name}\n")));
    assert!(found[0].is_some() && found[0] < found[1], "{both}");
    let error = caller.error(&["symbol", "@wbe/src/a.rs:2"]);
    assert!(error.contains("no directory has the name 'wbe'"), "{error}");
}

#[test]
fn what_only_looks_like_a_name_stays_as_it_is() {
    let here = git("alike", "here");
    here.write("@types/node.ts", "function f() {}\n");
    here.write("package.json", "{\n  \"@types/node\": \"1\"\n}\n");
    here.write("b.ts", "@web\nclass A {}\n");
    here.run("git", &["add", "--all"]);
    here.run("git", &["commit", "--quiet", "-m", "Types"]);
    here.run("git", &["branch", "@web"]);
    let folder = directory("elsewhere_alike");
    let caller = Caller::at(&here, &here.root)
        .in_session(&folder, "one")
        .with("PATH", path_without_ash());
    let check = || {
        assert!(caller.ard(&["read", "@types/node.ts"]).contains("f()"));
        assert!(caller.ard(&["read", "HEAD:@types/node.ts"]).contains("f()"));
        assert!(
            caller
                .ard(&["symbol", "package.json", "@types/node"])
                .contains('1')
        );
        // Text to look for is never a name.
        assert!(caller.ard(&["search", "@web"]).contains("1:\t@web\n"));
        assert!(
            caller
                .ard(&["search", "-e", "@web", "b.ts"])
                .contains("@web")
        );
        assert!(caller.ard(&["log", "@", "-n", "1"]).contains(" Types\n"));
    };
    check();
    assert!(caller.ard(&["log", "@web", "-n", "1"]).contains(" Types\n"));
    caller.ard(&["bind", "web", "src"]);
    check();
    // Both are there, so neither is taken.
    caller.ard(&["bind", "types", "src"]);
    let error = caller.error(&["read", "@types/node.ts"]);
    assert!(error.contains("write './@types' for the latter"), "{error}");
    assert!(caller.ard(&["read", "./@types/node.ts"]).contains("f()"));
}

#[test]
fn worktrees_have_names_of_their_own() {
    let here = git("sessions", "here");
    let _ = fs::remove_dir_all(here.root.with_file_name("side"));
    here.run("git", &["worktree", "add", "--quiet", "../side"]);
    let folder = directory("elsewhere_sessions");
    let at = |dir: &str| {
        let caller = Caller::at(&here, here.root.join(dir)).in_session(&folder, "");
        caller.with("PATH", path_without_ash())
    };
    at("").ard(&["bind", "code", "src"]);
    assert!(
        at("src")
            .ard(&["@code", "read", "a.rs"])
            .contains("of_here")
    );
    // It is the caller who has the name, wherever the command goes.
    assert!(
        at("")
            .ard(&["-C", "../side", "read", "@code/a.rs"])
            .contains("    3\n")
    );
    assert!(at("../side").ard(&["bind"]).starts_with("no names yet"));
    // Each has the same name for something else, and goes to the other one.
    let side = here.root.with_file_name("side");
    fs::create_dir(side.join("other")).unwrap();
    fs::write(side.join("other/a.rs"), "// of side\n").unwrap();
    at("../side").ard(&["bind", "code", "other"]);
    for (from, to, expected) in [
        ("src", "../../side", "of_here"),
        ("../side", "../here", "of side"),
    ] {
        for args in [
            &["-C", to, "@code", "read", "a.rs"][..],
            &["-C", to, "-C", "@code", "read", "a.rs"],
            &["-C", to, "read", "@code/a.rs"],
        ] {
            let output = at(from).ard(args);
            assert!(output.contains(expected), "{from}: {args:?}: {output}");
        }
        let names = at(from).ard(&["-C", to, "bind"]);
        assert_eq!(names, at(from).ard(&["bind"]), "{from}");
    }
    // The last one that is given wins.
    let output = at("src").ard(&["@code", "-C", "../../side/other", "read", "a.rs"]);
    assert!(output.contains("of side"), "{output}");
    let of_host = at("").with("CLAUDE_CODE_SESSION_ID", "abc");
    assert!(of_host.ard(&["bind"]).starts_with("no names yet"));
}

#[test]
fn names_from_several_calls_at_once_are_all_kept() {
    let here = git("at_once", "here");
    let folder = directory("elsewhere_at_once");
    let caller = Caller::at(&here, &here.root)
        .in_session(&folder, "one")
        .with("PATH", path_without_ash());
    let names: Vec<String> = (0..12).map(|number| format!("n{number}")).collect();
    let calls = names.iter().map(|name| {
        let mut command = ard(&["bind", name, "src"]);
        caller.prepare(&mut command);
        command.stdout(std::process::Stdio::null()).spawn().unwrap()
    });
    for mut call in calls.collect::<Vec<_>>() {
        assert!(call.wait().unwrap().success());
    }
    assert_eq!(caller.ard(&["bind"]).lines().count(), names.len());
}

#[test]
fn nothing_is_written_without_a_name() {
    let (here, web) = (git("clean", "here"), git("clean", "web"));
    let folder = directory("elsewhere_clean");
    let caller = Caller::at(&here, &here.root)
        .in_session(&folder, "one")
        .with("PATH", path_without_ash());
    let before = state(&web.root);
    let top = whole(&web, "");
    caller.ard(&["diff", &top]);
    caller.ard(&["log", &top]);
    caller.ard(&["bind"]);
    caller.error(&["@web", "diff"]);
    assert_eq!(state(&web.root), before);
    // Tools of the system may use the folder, too.
    let entries = fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap());
    let mut names = entries.map(|entry| entry.file_name().into_string().unwrap());
    assert!(!names.any(|name| name.starts_with("ard")));
}

/// Stands for `ash`, for one name at a time.
#[cfg(unix)]
const ASH: &str = r#"#!/bin/sh
cd "$(dirname "$0")/.." || exit
[ "$1" = --version ] || echo "$OLDPWD" >> places
echo "$*" >> calls
case "$1" in
--version) echo "ash 0.6.3" ;;
status) echo "{\"schema\":1,\"data\":{\"session\":\"x\",\"slots\":[$(cat slots)]}}" ;;
bind) shift; [ "$1" = --force ] && shift
    [ "$1" = bad ] && { echo "[ash] no space" >&2; exit 125; }
    echo "{\"name\":\"$1\",\"dir\":\"$2\",\"env\":[]}" > slots ;;
unbind) : > slots ;;
esac
"#;

#[cfg(unix)]
#[test]
fn names_are_shared_with_ash() {
    use std::os::unix::fs::PermissionsExt;

    let (here, web) = (git("ash", "here"), git("ash", "web"));
    let folder = directory("elsewhere_ash");
    let bin = here.root.join("bin");
    here.write("bin/ash", ASH);
    fs::set_permissions(bin.join("ash"), fs::Permissions::from_mode(0o755)).unwrap();
    here.write("slots", "");
    let alone = Caller::at(&here, &here.root)
        .in_session(&folder, "one")
        .with("PATH", path_without_ash());
    let both = Caller::at(&here, &here.root)
        .in_session(&folder, "one")
        .with("PATH", format!("{}:{}", bin.display(), path_without_ash()));
    let real = web.root.canonicalize().unwrap();
    let dir = real.to_str().unwrap();
    let calls = || {
        let calls = fs::read_to_string(here.root.join("calls")).unwrap_or_default();
        fs::write(here.root.join("calls"), "").unwrap();
        calls
    };

    // What one of them has bound, the other one knows.
    here.write("slots", format!("{{\"name\":\"web\",\"dir\":\"{dir}\"}}"));
    assert_eq!(both.ard(&["bind"]), format!("@web {dir} | also in ash\n"));
    assert!(both.ard(&["@web", "log"]).contains(" Second of web\n"));
    calls();
    both.ard(&["bind", "web", "../web"]);
    assert_eq!(calls(), "--version\nstatus --json\n");
    // By the directory of the caller, `ash` tells the session.
    both.ard(&["-C", "../web", "@web", "log"]);
    let places = fs::read_to_string(here.root.join("places")).unwrap();
    let root = here.root.canonicalize().unwrap();
    assert!(
        places.lines().all(|place| Path::new(place) == root),
        "{places}"
    );
    calls();
    assert!(
        both.error(&["bind", "web", "."])
            .contains("already the name of")
    );
    both.ard(&["bind", "--force", "web", "src"]);
    let src = here.root.join("src").canonicalize().unwrap();
    let expected = format!(
        "--version\nstatus --json\nbind --force web {}\n",
        src.display()
    );
    assert!(calls().ends_with(&expected));
    both.ard(&["unbind", "web"]);
    assert!(calls().ends_with("\nunbind web\n"));
    assert!(alone.ard(&["bind"]).starts_with("no names yet"));

    // It was not there before.
    alone.ard(&["bind", "web", "src"]);
    assert!(both.ard(&["@web", "read", "a.rs"]).contains("of_here"));
    here.write("slots", format!("{{\"name\":\"web\",\"dir\":\"{dir}\"}}"));
    let error = both.error(&["@web", "diff"]);
    assert!(error.contains("in ard and of") && error.contains("ard bind --force web DIR"));
    both.ard(&["bind", "--force", "web", "../web"]);
    assert_eq!(both.ard(&["bind"]), format!("@web {dir} | also in ash\n"));

    // Without an answer, it goes on without `ash`.
    here.write("slots", "?");
    both.ard(&["bind", "own", "src"]);
    assert!(both.ard(&["bind"]).starts_with("@own "));
    here.write("slots", "");
    assert!(
        both.error(&["bind", "bad", "src"])
            .contains("ash: no space")
    );

    // Another shell has the same name, and must not run a file called `status`.
    here.write("bin/ash", "#!/bin/sh\nexec sh \"$@\"\n");
    here.write("status", "echo > executed\n");
    both.ard(&["bind", "own", "src"]);
    assert!(!here.root.join("executed").exists());
}

#[test]
fn a_whole_path_in_the_current_repository_is_shown_as_before() {
    let here = git("exact", "here");
    let caller = Caller::at(&here, &here.root);
    let file = whole(&here, "src/a.rs");
    let output = caller.ard(&["diff", &file]);
    assert!(output.starts_with("src/a.rs | +1 -1"), "{output}");
}
