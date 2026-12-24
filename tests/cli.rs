//! Runs the built binary and checks streams, exit codes and JSON.

mod common;

use std::process::Stdio;

use common::{ard, json_error, text};

#[test]
fn help_and_version_succeed_on_stdout() {
    let cases: [&[&str]; 5] = [
        &["--help"],
        &["--version"],
        &["help"],
        &["help", "read"],
        &["a.rs", "--help"],
    ];
    for args in cases {
        let output = ard(args).output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{args:?}");
        assert!(text(&output.stdout).contains("ard"), "{args:?}");
        assert_eq!(text(&output.stderr), "");
    }
}

#[test]
fn help_tells_an_agent_which_command_to_use() {
    let output = ard(&["--help"]).output().unwrap();
    let help = text(&output.stdout);
    let (_, guide) = help.split_once("Which command to use:").unwrap();
    for part in [
        "ard search PATTERN",
        "ard outline FILE",
        "ard symbol FILE NAME",
        "ard read FILE -s 40 -e 80",
        "ard search PATTERN -W",
        "a.rs:10-40,80-95",
        "add -N to 'read' or 'symbol'",
        "marked 'block'",
        "'next:'",
        "COMMAND 2>&1 | ard",
        "ard read FILE --log",
        "set -o pipefail",
        "Exit codes: 0",
    ] {
        assert!(guide.contains(part), "{part}");
    }
    for line in guide.lines() {
        assert!(line.len() <= 82, "too wide: {line}");
    }

    // The guide belongs to the program as a whole.
    let output = ard(&["read", "--help"]).output().unwrap();
    assert!(!text(&output.stdout).contains("Which command to use"));
}

#[test]
fn usage_errors_go_to_stderr_without_json() {
    let cases: [&[&str]; 7] = [
        &[],
        &["--bogus"],
        &["read"],
        &["outline"],
        &["symbol", "a.rs"],
        &["a.rs", "--col", "5"],
        &["--max-chars", "0", "read", "a.rs"],
    ];
    for args in cases {
        let output = ard(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert_eq!(text(&output.stdout), "", "{args:?}");
        assert!(!output.stderr.is_empty(), "{args:?}");
    }
}

#[test]
fn usage_errors_are_json_on_stdout_with_json() {
    let cases: [(&[&str], Option<&str>, &str); 10] = [
        (&["--json"], None, "subcommand"),
        (&["--json", "--bogus"], None, "--bogus"),
        (&["read", "--json"], Some("read"), "<FILE[:LINES]>..."),
        (&["read", "--bogus", "--json"], Some("read"), "--bogus"),
        (
            &["--max-chars", "0", "--json", "a.rs"],
            Some("read"),
            "at least 1",
        ),
        (
            &["--max-line-len", "x", "read", "a.rs", "--json"],
            Some("read"),
            "at least 1",
        ),
        (&["a.rs", "-s", "0", "--json"], Some("read"), "at least 1"),
        (
            &["a.rs", "-s", "1", "-s", "9", "--json"],
            Some("read"),
            "tip: to read several places at once, use 'ard read a.rs:10-40,80-95 b.rs:5-9'",
        ),
        (
            &["a.rs", "-e", "2", "-n", "2", "--json"],
            Some("read"),
            "cannot be used with",
        ),
        (
            &["a.rs", "-s", "3", "-e", "2", "--json"],
            Some("read"),
            "before start line",
        ),
    ];
    for (args, command, expected) in cases {
        let json = json_error(&ard(args).output().unwrap(), "usage");
        assert_eq!(json["command"].as_str(), command, "{args:?}");
        let message = json["error"]["message"].as_str().unwrap();
        assert!(message.contains(expected), "{args:?}: {message}");
    }
}

#[test]
fn json_after_a_double_dash_belongs_to_the_command() {
    let output = ard(&["exec", "--shims", "missing", "--", "tool", "--json"]).output();
    let output = output.unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(text(&output.stdout), "");
}

#[test]
fn planned_commands_fail_and_say_so() {
    for name in ["batch", "pack", "mcp"] {
        let json = json_error(&ard(&[name, "a.rs", "--json"]).output().unwrap(), "usage");
        assert_eq!(json["command"], name);
        let message = json["error"]["message"].as_str().unwrap();
        assert!(message.contains("not implemented"), "{message}");
    }
}

#[test]
fn a_file_without_a_command_means_read() {
    let cases: [(&[&str], &str, &str); 6] = [
        (&["a.rs", "-s", "10", "-e", "20", "--json"], "read", "io"),
        (&["--max-chars", "50", "--json", "a.rs"], "read", "io"),
        // A command name wins; `./` reaches the file.
        (&["--json", "search"], "search", "usage"),
        (&["--json", "./search"], "read", "io"),
        // The value of an option is not the first positional.
        (
            &["--json", "--max-chars", "50", "search"],
            "search",
            "usage",
        ),
        (
            &["--json", "--max-chars=50", "--", "-dash.rs"],
            "read",
            "io",
        ),
    ];
    for (args, command, code) in cases {
        let json = json_error(&ard(args).output().unwrap(), code);
        assert_eq!(json["command"], command, "{args:?}");
    }
}

#[test]
fn a_mistyped_command_is_pointed_out_unless_such_a_file_exists() {
    let dir = common::directory("mistyped");
    let run = |args: &[&str]| ard(args).current_dir(&dir).output().unwrap();
    let cases: [(&[&str], &str); 3] = [
        (&["outlin", "a.rs", "--json"], "'ard outline'"),
        (&["--json", "serach", "x", "--bogus"], "'ard search'"),
        (&["reed", "--json"], "'ard read'"),
    ];
    for (args, expected) in cases {
        let json = json_error(&run(args), "io");
        let message = json["error"]["message"].as_str().unwrap();
        assert!(message.contains(expected), "{message}");
    }
    // Only the shorthand is ambiguous, and only without such a file.
    let json = json_error(&run(&["read", "outlin", "--json"]), "io");
    let message = json["error"]["message"].as_str().unwrap();
    assert!(!message.contains("did you mean"), "{message}");
    std::fs::write(dir.join("outlin"), "x").unwrap();
    assert_eq!(run(&["outlin"]).status.code(), Some(0));
}

#[test]
fn invalid_variable_is_a_usage_error_unless_an_option_replaces_it() {
    let mut command = ard(&["--json", "read", "a.rs"]);
    let output = command.env("ARD_MAX_CHARS", "12k").output().unwrap();
    let json = json_error(&output, "usage");
    let message = json["error"]["message"].as_str().unwrap();
    assert!(message.contains("ARD_MAX_CHARS"), "{message}");

    let mut command = ard(&["--json", "--max-chars", "50", "read", "a.rs"]);
    let output = command.env("ARD_MAX_CHARS", "12k").output().unwrap();
    json_error(&output, "io");
}

#[cfg(unix)]
#[test]
fn arguments_that_are_not_utf8_do_not_crash() {
    use std::os::unix::ffi::OsStrExt;
    let mut command = ard(&["--json"]);
    command.arg(std::ffi::OsStr::from_bytes(b"re\xffd"));
    let json = json_error(&command.output().unwrap(), "io");
    assert_eq!(json["command"], "read");
}

#[test]
fn a_closed_pipe_ends_quietly_with_the_usual_exit_code() {
    for (args, code) in [(["--help"], 0), (["--json"], 2)] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let output = ard(&args)
            .stdout(writer)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
            .wait_with_output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{args:?}");
        assert_eq!(text(&output.stderr), "", "{args:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_failed_write_is_an_error() {
    let full = std::fs::File::create("/dev/full").unwrap();
    let output = ard(&["--help"])
        .stdout(full)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
        .wait_with_output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("cannot write output"));
}
