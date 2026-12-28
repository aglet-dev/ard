#![allow(dead_code, reason = "no test file uses all of it")]

pub mod repo;

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use serde_json::Value;

/// The built binary with `args`, without limits from the environment.
pub fn ard(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ard"));
    command.args(args);
    isolate(&mut command);
    command
}

pub fn isolate(command: &mut Command) {
    command.stdin(Stdio::null());
    for name in [
        "ARD_MAX_CHARS",
        "ARD_MAX_LINE_LEN",
        "ARD_MAX_MATCHES",
        "ARD_PASSTHROUGH",
        "ARD_BIN",
        "ARD_SHIM_DIR",
        "ARD_STDOUT_ID",
        "ARD_NEXT_BASH_ENV",
        "ARD_FALLBACK",
        "BASH_ENV",
        "GREP_OPTIONS",
        "ASH_SESSION",
        "CLAUDE_CODE_SESSION_ID",
    ] {
        command.env_remove(name);
    }
    // Notes of the developer are not touched.
    let state = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("state");
    command.env("ARD_STATE_DIR", state);
}

pub fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

/// Checks a failed `--json` call: one JSON object on stdout, nothing on
/// stderr, exit code 2. Returns the object.
pub fn json_error(output: &Output, code: &str) -> Value {
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(text(&output.stderr), "");
    let stdout = text(&output.stdout);
    assert!(stdout.ends_with("}\n"), "{stdout}");
    let json: Value = serde_json::from_str(stdout).unwrap();
    assert_eq!(json["schema"], 1);
    assert_eq!(json["ok"], false);
    assert_eq!(json["truncated"], false);
    assert!(json["data"].is_null() && json["next"].is_null());
    assert_eq!(json["error"]["code"], code, "{stdout}");
    json
}

/// An empty directory for one test.
pub fn directory(name: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}
