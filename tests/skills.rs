//! The help is a set of Agent Skills: their form, and whether what they say
//! can be done.

mod common;
#[path = "common/shell.rs"]
mod shell;

use std::collections::BTreeSet;
use std::fmt::Write;
use std::path::Path;
use std::process::Command;

use common::repo::Repo;
use common::{ard, directory, isolate, json_error, text};

const COMMANDS: [&str; 13] = [
    "read", "outline", "symbol", "search", "diff", "log", "blame", "note", "bind", "unbind",
    "shims", "exec", "env",
];

fn printed(args: &[&str]) -> String {
    let output = ard(args).output().unwrap();
    assert_eq!(text(&output.stderr), "", "{args:?}");
    assert_eq!(output.status.code(), Some(0), "{args:?}");
    text(&output.stdout).to_owned()
}

/// Every skill, with the name that it has to have.
fn skills() -> Vec<(String, String)> {
    let of_command = |command| (format!("ard-{command}"), printed(&["skills", command]));
    let mut skills = vec![("ard".to_owned(), printed(&["--help"]))];
    skills.extend(COMMANDS.map(of_command));
    skills
}

#[test]
fn every_skill_has_the_form_of_the_specification() {
    for (name, skill) in skills() {
        // Two plain values, which mean the same to every YAML parser.
        let rest = skill.strip_prefix("---\nname: ").unwrap();
        let (found, rest) = rest.split_once("\ndescription: ").unwrap();
        let (description, body) = rest.split_once("\n---\n\n# ").unwrap();
        assert_eq!(found, name);
        for part in ["\n", ": ", " #"] {
            assert!(!description.contains(part), "{name}: {part:?}");
        }
        assert!(description.starts_with(|first: char| first.is_ascii_uppercase()));
        assert!(description.ends_with('.'), "{name}");
        assert!(description.chars().count() <= 1024, "{name}");
        // What it does, and when to use it.
        assert!(description.contains("Use it "), "{name}");

        assert!(body.starts_with(&name.replace('-', " ")), "{name}");
        assert!(!skill.contains('\r') && !skill.contains("{{"), "{name}");
        assert!(skill.ends_with('\n') && !skill.ends_with("\n\n"), "{name}");
        // An agent should see it whole at once.
        assert!(skill.chars().count() < 8000, "{name}");
    }
}

#[test]
fn the_skill_of_the_program_is_short_and_leads_to_the_others() {
    let skill = printed(&["--help"]);
    assert!(skill.chars().count() < 4500, "{}", skill.chars().count());
    for part in [
        "`ard skills COMMAND`",
        "ard search 'open|close' src",
        "-W",
        "a.rs:10-40,80-95",
        "`-N` leaves the numbers out of `read`",
        "marked `block`",
        "`next:`",
        "2>&1 | ard",
        "build and test with `ash run`",
        "`set -o pipefail`",
        "Exit codes: 0",
        "`--max-chars N`",
    ] {
        assert!(skill.contains(part), "{part}");
    }
    for command in COMMANDS {
        let is_named =
            skill.contains(&format!("\nard {command} ")) || skill.contains(&format!("`{command}`"));
        assert!(is_named || skill.contains(&format!("\nard {command}\n")));
    }
}

#[test]
fn all_ways_to_ask_for_help_print_the_same() {
    let whole = printed(&["--help"]);
    for args in [
        &["-h"][..],
        &["help"],
        &["skills"],
        &["skills", "ard"],
        &["skills", "skills"],
        &["skills", "--help"],
    ] {
        assert_eq!(printed(args), whole, "{args:?}");
    }
    for command in COMMANDS {
        let skill = printed(&["skills", command]);
        assert_ne!(skill, whole);
        for args in [[command, "--help"], [command, "-h"], ["help", command]] {
            assert_eq!(printed(&args), skill, "{args:?}");
        }
    }
    assert_eq!(printed(&["a.rs", "--help"]), printed(&["skills", "read"]));
}

#[test]
fn a_skill_can_be_had_as_json() {
    let json = printed(&["skills", "search", "--json"]);
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["command"], "skills");
    assert_eq!(json["ok"], true);
    assert_eq!(json["data"]["topic"], "search");
    assert_eq!(json["data"]["text"], printed(&["skills", "search"]));
}

#[test]
fn an_unknown_command_has_no_skill() {
    for (name, expected) in [
        (
            "serach",
            "no command is called 'serach'; did you mean 'ard skills search'?",
        ),
        (
            "main.rs",
            "there are skills for read, outline, symbol, search, diff,",
        ),
        ("batch", "'batch' is not implemented in this build"),
    ] {
        let json = json_error(&ard(&["skills", name, "--json"]).output().unwrap(), "usage");
        let message = json["error"]["message"].as_str().unwrap();
        assert!(message.contains(expected), "{message}");
    }
    let json = json_error(&ard(&["skill", "search", "--json"]).output().unwrap(), "io");
    let message = json["error"]["message"].as_str().unwrap();
    assert!(message.contains("did you mean 'ard skills'?"), "{message}");
}

/// Options that a text names in backticks, such as `-W` or `-m MAX`.
fn named_options(text: &str) -> BTreeSet<&str> {
    let code = text.split('`').skip(1).step_by(2);
    let first = code.filter_map(|code| code.split_whitespace().next());
    first
        .filter(|word| word.starts_with('-') && !word.trim_start_matches('-').is_empty())
        .collect()
}

#[test]
fn every_option_is_listed_and_no_other_is_named() {
    for command in COMMANDS {
        let skill = printed(&["skills", command]);
        let blocks: Vec<&str> = skill.split("```").collect();
        let prose = blocks.into_iter().step_by(2).collect::<String>();
        let (prose, options) = prose.split_once("## Arguments and options").unwrap();
        let options = named_options(options);
        assert!(options.contains("--json"), "{command}");
        let unknown: Vec<_> = named_options(prose).difference(&options).copied().collect();
        assert_eq!(unknown, [""; 0], "{command}");
    }
    let search = printed(&["skills", "search"]);
    for line in [
        "\nUsage: `ard search [OPTIONS] <PATTERN> [PATH]...` or `ard search [OPTIONS] -e ",
        "\n- `PATTERN`: Regular expression to look for\n",
        "\n- `-g GLOB`, `--glob GLOB`: Search only files that GLOB matches,",
        "\n- `-F`, `--fixed-strings`: ",
    ] {
        assert!(search.contains(line), "{line}");
    }
    let diff = printed(&["skills", "diff"]);
    assert!(diff.contains("\n- `--staged`, `--cached`: "));
}

/// The lines of code in the skill, without the remarks behind them.
fn examples(skill: &str) -> Vec<&str> {
    let blocks = skill.split("```sh\n").skip(1);
    let lines = blocks.flat_map(|block| block.split("```").next().unwrap().lines());
    lines
        .map(|line| line.split_once("  #").map_or(line, |(code, _)| code).trim())
        .filter(|line| !line.is_empty())
        .collect()
}

/// A project that has everything the examples speak of.
fn project() -> Repo {
    let repo = Repo::git("skills/project");
    let source = |detail: &str| {
        let mut code = format!(
            "/// Opens a file.\npub fn open_file(name: &str) -> Reader {{\n    {detail}\n    \
             close(name)\n}}\n\npub struct Reader;\n\nimpl Reader {{\n    pub fn close(self) {{}}\n}}\n\n"
        );
        for number in 0..60 {
            let _ = writeln!(code, "fn step_{number}() {{}}");
            code.push('\n');
        }
        code
    };
    let git = |args: &[&str]| repo.run("git", args);
    let commit = |message: &str| {
        git(&["add", "."]);
        git(&["commit", "--quiet", "-m", message]);
    };
    repo.write("src/a.rs", source("let step = 1;"));
    repo.write("src/b.rs", "fn open() {}\n".repeat(50));
    repo.write("src/c.rs", "// a line\n".repeat(300));
    repo.write(
        "src/net/mod.rs",
        "pub fn connect() {}\n\npub fn listen() {}\n",
    );
    repo.write("README.md", "# Project\n\n## Installing\n\nCopy it.\n");
    repo.write(
        "ci.yml",
        "jobs:\n  test:\n    steps:\n      - uses: checkout\n      - run: cargo test\n",
    );
    repo.write(
        "out.log",
        "line\n".repeat(9000) + "error: it failed\nthe end\n",
    );
    repo.write("manual.pdf", pdf(5));
    commit("Start");
    git(&["tag", "v1.0"]);
    for (number, tag) in [(2, "v1.1"), (3, "v1.2"), (4, "v1.3")] {
        repo.write("src/a.rs", source(&format!("let step = {number};")));
        commit(&format!("Step {number}"));
        git(&["tag", tag]);
    }
    repo.write("src/a.rs", source("let step = 5;"));
    git(&["add", "."]);
    repo.write("src/a.rs", source("let step = 6;"));
    repo.write(
        "bin/cargo",
        "#!/bin/sh\necho 'test result: FAILED'\nexit 101\n",
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(repo.root.join("bin/cargo"), mode).unwrap();
    }
    repo
}

/// Pages without anything on them.
fn pdf(pages: usize) -> String {
    let kids: String = (0..pages)
        .map(|page| format!("{} 0 R ", page + 3))
        .collect();
    let mut objects = vec![
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        format!("<</Type/Pages/Count {pages}/Kids[{kids}]>>"),
    ];
    let page = "<</Type/Page/Parent 2 0 R/MediaBox[0 0 600 800]>>";
    objects.extend(vec![page.to_owned(); pages]);
    let mut file = "%PDF-1.7\n".to_owned();
    let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (index, object) in objects.iter().enumerate() {
        let _ = writeln!(table, "{:010} 00000 n ", file.len());
        let _ = write!(file, "{} 0 obj\n{object}\nendobj\n", index + 1);
    }
    let start = file.len();
    let size = objects.len() + 1;
    file + &table + &format!("trailer\n<</Size {size}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF")
}

#[test]
fn every_example_works() {
    let repo = project();
    let program = Path::new(env!("CARGO_BIN_EXE_ard")).parent().unwrap();
    let path = std::env::var_os("PATH").unwrap();
    let mut path: Vec<_> = std::env::split_paths(&path).collect();
    path.splice(0..0, [repo.root.join("bin"), program.to_owned()]);
    let path = std::env::join_paths(path).unwrap();
    let shell = shell::bash();
    // Another repository, and a session with names for directories.
    let web = Repo::git("skills/web");
    web.write("src/a.rs", "fn open_file() {}\n".repeat(50));
    web.run("git", &["add", "."]);
    web.run("git", &["commit", "--quiet", "-m", "Start"]);
    web.run(
        "git",
        &["commit", "--quiet", "--allow-empty", "-m", "Go on"],
    );
    web.write("src/a.rs", "fn open_file() {}\n".repeat(51));
    let folder = directory("skills_session");
    let state = directory("skills_state");
    let mut count = 0;
    for (name, skill) in skills() {
        let examples = examples(&skill);
        assert!(!examples.is_empty(), "{name}");
        for example in examples {
            if example.contains(".pdf") && !cfg!(feature = "pdf") {
                continue;
            }
            let mut command = Command::new(&shell.program);
            command.arg(shell.options).arg(example);
            isolate(&mut command);
            repo.isolate(&mut command);
            command.current_dir(&repo.root).env("PATH", &path);
            // Bash and Windows each have a variable for the home directory.
            command.env("HOME", &repo.root);
            command.env("USERPROFILE", &repo.root);
            command.env("COMMAND", "cat ci.yml");
            command.env("ARD_STATE_DIR", &state);
            for name in ["TMPDIR", "TMP", "TEMP"] {
                command.env(name, &folder);
            }
            let output = command.output().unwrap();
            let errors = String::from_utf8_lossy(&output.stderr);
            assert_eq!(errors, "", "{name}: {example}");
            assert_eq!(output.status.code(), Some(0), "{name}: {example}");
            let is_silent = example.starts_with("eval ");
            assert_eq!(output.stdout.is_empty(), is_silent, "{name}: {example}");
            count += 1;
        }
    }
    assert!(count > 50, "{count}");
}
