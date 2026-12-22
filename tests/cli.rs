//! Runs the built binary and checks streams, exit codes and JSON.

use std::process::{Command, Output, Stdio};

use serde_json::Value;

fn ard(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ard"));
    command.args(args).stdin(Stdio::null());
    for name in [
        "ARD_MAX_CHARS",
        "ARD_MAX_LINE_LEN",
        "ARD_MAX_MATCHES",
        "ARD_PASSTHROUGH",
    ] {
        command.env_remove(name);
    }
    command
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

/// Checks a `--json` usage error: one JSON object on stdout, nothing on
/// stderr, exit code 2. Returns the object.
fn usage_error(output: &Output) -> Value {
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(text(&output.stderr), "");
    let stdout = text(&output.stdout);
    assert!(stdout.ends_with("}\n"), "{stdout}");
    let json: Value = serde_json::from_str(stdout).unwrap();
    assert_eq!(json["schema"], 1);
    assert_eq!(json["ok"], false);
    assert_eq!(json["error"]["code"], "usage");
    json
}

#[test]
fn help_and_version_succeed_on_stdout() {
    for args in [["--help"], ["--version"]] {
        let output = ard(&args).output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{args:?}");
        assert!(text(&output.stdout).contains("ard"), "{args:?}");
        assert_eq!(text(&output.stderr), "");
    }
}

#[test]
fn usage_errors_go_to_stderr_without_json() {
    let cases: [&[&str]; 4] = [&[], &["--bogus"], &["a.rs"], &["--max-chars", "0", "read"]];
    for args in cases {
        let output = ard(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert_eq!(text(&output.stdout), "", "{args:?}");
        assert!(!output.stderr.is_empty(), "{args:?}");
    }
}

#[test]
fn usage_errors_are_json_on_stdout_with_json() {
    let cases: [(&[&str], &str); 4] = [
        (&["--json"], "subcommand"),
        (&["--json", "--bogus"], "--bogus"),
        (&["--max-chars", "0", "--json", "read"], "at least 1"),
        (
            &["--max-line-len", "x", "read", "a.rs", "--json"],
            "at least 1",
        ),
    ];
    for (args, expected) in cases {
        let json = usage_error(&ard(args).output().unwrap());
        assert!(json["command"].is_null(), "{args:?}");
        let message = json["error"]["message"].as_str().unwrap();
        assert!(message.contains(expected), "{args:?}: {message}");
        assert!(!message.contains('\n'), "{args:?}: {message}");
    }
}

#[test]
fn json_after_a_double_dash_belongs_to_the_command() {
    let output = ard(&["exec", "--", "tool", "--json"]).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(text(&output.stdout), "");
}

#[test]
fn planned_commands_fail_and_say_so() {
    for name in [
        "read", "outline", "symbol", "search", "batch", "pack", "mcp", "shims", "exec", "env",
    ] {
        let json = usage_error(&ard(&[name, "a.rs", "--json"]).output().unwrap());
        assert_eq!(json["command"], name);
        let message = json["error"]["message"].as_str().unwrap();
        assert!(message.contains("not implemented"), "{message}");
    }
}

#[test]
fn a_file_without_a_command_means_read() {
    let cases: [(&[&str], &str); 8] = [
        (&["a.rs", "-s", "10", "-e", "20", "--json"], "read"),
        (&["--max-chars", "50", "--json", "a.rs"], "read"),
        (&["--json", "dir/漢 字.rs"], "read"),
        // A command name wins; `./` reaches the file.
        (&["--json", "search"], "search"),
        (&["--json", "./search"], "read"),
        // The value of an option is not the first positional.
        (&["--json", "--max-chars", "50", "search"], "search"),
        (&["--json", "--max-chars=50", "--", "-dash.rs"], "read"),
        (&["--json", "-"], "read"),
    ];
    for (args, command) in cases {
        let json = usage_error(&ard(args).output().unwrap());
        assert_eq!(json["command"], command, "{args:?}");
    }
    let short = ard(&["a.rs", "-s", "10"]).output().unwrap();
    let full = ard(&["read", "a.rs", "-s", "10"]).output().unwrap();
    assert_eq!(short, full);
}

#[test]
fn invalid_variable_is_a_usage_error_unless_an_option_replaces_it() {
    let mut command = ard(&["--json", "read", "a.rs"]);
    let json = usage_error(&command.env("ARD_MAX_CHARS", "12k").output().unwrap());
    let message = json["error"]["message"].as_str().unwrap();
    assert!(message.contains("ARD_MAX_CHARS"), "{message}");

    let mut command = ard(&["--json", "--max-chars", "50", "read", "a.rs"]);
    let json = usage_error(&command.env("ARD_MAX_CHARS", "12k").output().unwrap());
    let message = json["error"]["message"].as_str().unwrap();
    assert!(message.contains("not implemented"), "{message}");
}

#[cfg(unix)]
#[test]
fn arguments_that_are_not_utf8_do_not_crash() {
    use std::os::unix::ffi::OsStrExt;
    let mut command = ard(&["--json"]);
    command.arg(std::ffi::OsStr::from_bytes(b"re\xffd"));
    let json = usage_error(&command.output().unwrap());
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
