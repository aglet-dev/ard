//! End-to-end tests of output read from a pipe and of `ard read --log`.

mod common;
#[path = "common/shell.rs"]
mod shell;

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use common::{ard, directory, json_error, text};
use serde_json::Value;
use shell::bash;

/// Runs `ard` with `args` and `input` on a pipe.
fn pipe(input: &[u8], args: &[&str]) -> Output {
    let mut command = ard(args);
    command.stdin(Stdio::piped());
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    // `ard` prints nothing before the input ends, so this cannot block. It fails
    // if `ard` has nothing to read for and is done already.
    let _ = child.stdin.take().unwrap().write_all(input);
    child.wait_with_output().unwrap()
}

fn shown(output: &Output) -> &str {
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(text(&output.stderr), "");
    text(&output.stdout)
}

/// 2000 lines of a test run with two failures in the middle.
fn test_run() -> String {
    let mut log = String::from("   Compiling demo v0.1.0\n\nrunning 1996 tests\n");
    for n in 4..=2000 {
        log += &match n {
            700 => "test parser::reads_an_empty_file ... FAILED\n".to_owned(),
            1200 => "thread 'parser' panicked at src/parser.rs:12:5:\n".to_owned(),
            1201 => "assertion `left == right` failed\n".to_owned(),
            1202 => "  left: 1\n".to_owned(),
            1203 => " right: 2\n".to_owned(),
            2000 => "test result: FAILED. 1995 passed; 1 failed; 0 ignored\n".to_owned(),
            n => format!("test parser::case_{n} ... ok\n"),
        };
    }
    log
}

const EXIT_CODE_NOTE: &str = "exit code is ard's, not the command's, unless pipefail is set";

#[test]
fn short_output_is_passed_on_with_one_line_above_it() {
    let output = pipe(b"one\n\n  two\n", &[]);
    let expected = format!("stdin: 3 lines | {EXIT_CODE_NOTE}\none\n\n  two\n");
    assert_eq!(shown(&output), expected);
    for args in [&["-"][..], &["read", "-"]] {
        assert_eq!(shown(&pipe(b"one\n\n  two\n", args)), expected);
    }
    // Lines are cut only if something has to be.
    let long = "x".repeat(5000);
    assert!(shown(&pipe(long.as_bytes(), &[])).contains(&long));
}

#[test]
fn output_without_text_is_not_taken_for_missing_input() {
    let output = pipe(b"", &[]);
    assert_eq!(shown(&output), format!("stdin: empty | {EXIT_CODE_NOTE}\n"));
}

#[test]
fn without_a_pipe_or_a_file_there_is_help() {
    let skill = "---\nname: ard\n";
    for (args, expected) in [(&[][..], skill), (&["--max-chars", "10"], "Usage: ard")] {
        let output = ard(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(text(&output.stderr).contains(expected), "{args:?}");
    }
    for args in [&["--help"][..], &["-V"], &["--version"]] {
        let output = pipe(b"ignored\n", args);
        assert!(!shown(&output).contains("ignored"));
    }
}

#[test]
fn long_output_keeps_its_start_its_end_and_the_errors() {
    let log = test_run();
    let output = pipe(log.as_bytes(), &["--max-chars", "2000"]);
    let out = shown(&output);
    let header = out.lines().next().unwrap();
    assert!(header.starts_with("stdin: "), "{header}");
    assert!(
        header.contains(" of 2000 lines | 4 error lines recognised, all shown | "),
        "{header}"
    );
    assert!(header.ends_with(EXIT_CODE_NOTE), "{header}");
    for part in [
        "running 1996 tests\n",
        "\n[ard: lines ",
        "\ntest parser::reads_an_empty_file ... FAILED\n",
        "\nthread 'parser' panicked at src/parser.rs:12:5:\nassertion `left == right` failed\n  left: 1\n right: 2\n",
        "\ntest result: FAILED. 1995 passed; 1 failed; 0 ignored\n",
    ] {
        assert!(out.contains(part), "{part:?} is missing in\n{out}");
    }
    let last = out.lines().last().unwrap();
    assert_eq!(
        last,
        "to read the rest: COMMAND > FILE 2>&1; echo \"exit code $?\"; ard read FILE --log"
    );
    let body: usize = out
        .lines()
        .skip(1)
        .map(|line| line.chars().count() + 1)
        .sum();
    assert!(body - last.len() - 1 <= 2000, "{body}");
}

#[test]
fn it_never_says_that_there_was_no_error() {
    let mut log = String::new();
    for n in 0..3000 {
        log += &format!("item {n} is as it should be\n");
    }
    let output = pipe(log.as_bytes(), &[]);
    let header = shown(&output).lines().next().unwrap();
    assert!(
        header.contains("no error recognised, which does not prove success"),
        "{header}"
    );

    // Too many to show: the number is given, and where they are.
    log.clear();
    for n in 0..3000 {
        log += &format!("a.c:{n}:1: error: x\n");
    }
    let output = pipe(log.as_bytes(), &["--max-chars", "1000"]);
    let out = shown(&output);
    assert!(out.contains("3000 error lines recognised, "), "{out}");
    let left_out = out
        .lines()
        .filter_map(|line| line.strip_prefix("[ard: lines "));
    let counts = left_out.map(|line| {
        let (_, count) = line.split_once(": ").unwrap();
        count.split(' ').next().unwrap().parse::<usize>().unwrap()
    });
    let shown = out.lines().filter(|line| line.starts_with("a.c:")).count();
    assert_eq!(counts.sum::<usize>() + shown, 3000);
}

#[test]
fn colours_progress_and_repeated_lines_take_no_room() {
    let mut log = String::from("\u{1b}[1m\u{1b}[32mstart\u{1b}[0m\n");
    for n in 0..100 {
        log += &format!("\rfetching {n}%");
    }
    log += "\rfetched\n";
    log += &"waiting for a lock\n".repeat(500);
    let output = pipe(log.as_bytes(), &[]);
    let expected = format!(
        "stdin: 502 lines | without 100 overwritten progress messages | {EXIT_CODE_NOTE}\n\
         start\nfetched\nwaiting for a lock\n[ard: line 3 repeated 499 more times]\n"
    );
    assert_eq!(shown(&output), expected);
}

#[test]
fn an_error_far_into_a_long_line_is_shown() {
    let long = format!("{} error: it broke {}", "x".repeat(4000), "y".repeat(9000));
    let log = format!("start\n{long}\nend\n");
    let output = pipe(log.as_bytes(), &["--max-chars", "3000"]);
    let out = shown(&output);
    assert!(out.contains("\n[truncated "), "{out}");
    assert!(out.contains(" error: it broke yyy"), "{out}");
}

#[test]
fn times_of_github_actions_are_left_out() {
    let log = "2026-12-24T10:00:00.1234567Z ##[group]Run make\r\n\
               2026-12-24T10:00:01.1234567Z ##[error]Process completed with exit code 2.\r\n";
    let output = pipe(log.as_bytes(), &["--json"]);
    let json: Value = serde_json::from_str(shown(&output)).unwrap();
    let lines = json["data"]["lines"].as_array().unwrap();
    assert_eq!(
        lines[1]["text"],
        "##[error]Process completed with exit code 2."
    );
    assert_eq!(lines[1]["error"], true);
    assert!(shown(&pipe(log.as_bytes(), &[])).contains(" | without the time of each line | "));
}

#[test]
fn a_saved_log_can_be_read_on() {
    let dir = directory("saved_log");
    fs::write(dir.join("build.log"), test_run()).unwrap();
    let run = |args: &[&str]| ard(args).current_dir(&dir).output().unwrap();
    let output = run(&["read", "build.log", "--log", "--max-chars", "2000"]);
    let out = shown(&output);
    assert!(out.starts_with("build.log: "), "{out}");
    assert!(!out.contains("exit code"), "{out}");
    assert!(
        out.contains("\n700:\ttest parser::reads_an_empty_file ... FAILED\n"),
        "{out}"
    );
    assert!(out.contains("\n1202\t  left: 1\n"), "{out}");
    assert_eq!(
        shown(&run(&["build.log", "--log", "--max-chars", "2000"])),
        out
    );

    // `next:` holds all that was left out.
    let next = out
        .lines()
        .find_map(|line| line.strip_prefix("next: ard "))
        .unwrap();
    let left_out: Vec<&str> = out
        .lines()
        .filter_map(|line| line.strip_prefix("[ard: line"))
        .map(|line| {
            line.trim_start_matches('s')
                .trim_start()
                .split(' ')
                .next()
                .unwrap()
        })
        .collect();
    let unquoted = next.replace('"', "");
    assert_eq!(
        unquoted,
        format!("read build.log:{} --max-chars 2000", left_out.join(","))
    );
    let args: Vec<&str> = unquoted.split(' ').collect();
    assert!(shown(&run(&args)).starts_with("build.log"));

    // Without the option nothing changes.
    let plain = run(&["read", "build.log", "-n", "2"]);
    assert_eq!(
        shown(&plain),
        "build.log:1-2 of 2000\n1\t   Compiling demo v0.1.0\n2\t\n"
    );
}

#[test]
fn a_log_without_line_numbers_keeps_the_option_in_next() {
    let dir = directory("log_without_numbers");
    fs::write(dir.join("a.log"), test_run()).unwrap();
    let mut command = ard(&["a.log", "--log", "-N", "--max-chars", "1000"]);
    let output = command.current_dir(&dir).output().unwrap();
    let out = shown(&output);
    assert!(
        out.contains("\n   Compiling demo v0.1.0\n") || out.contains("\nrunning"),
        "{out}"
    );
    let (_, hints) = out.split_once("\n--\nnext: ").unwrap();
    assert!(hints.lines().next().unwrap().ends_with(" -N"), "{hints}");
}

#[test]
fn the_rest_of_a_cut_line_can_be_read() {
    let dir = directory("log_cut_line");
    let long = "é".repeat(400);
    let filler = "a line to fill the budget\n".repeat(3);
    let filler: String = (0..900).map(|n| format!("{n} {filler}")).collect();
    let log = format!("{long}\n\u{1b}[31m{long}\u{1b}[0m!\n{filler}");
    fs::write(dir.join("a.log"), log).unwrap();
    let run = |args: &[&str]| ard(args).current_dir(&dir).output().unwrap();
    let output = run(&["a.log", "--log"]);
    let out = shown(&output);
    assert!(
        out.contains("rest of line 1: ard read a.log -s 1 --col 301\n"),
        "{out}"
    );
    let json = run(&["a.log", "--log", "--json"]);
    let json: Value = serde_json::from_str(shown(&json)).unwrap();
    assert_eq!(json["data"]["lines"][0]["truncated_chars"], 100);
    assert_eq!(
        json["next"][2].as_str().unwrap().split(':').next(),
        Some("a.log")
    );
}

#[test]
fn json_has_the_lines_and_what_was_left_out() {
    let output = pipe(test_run().as_bytes(), &["--json", "--max-chars", "2000"]);
    let json: Value = serde_json::from_str(shown(&output)).unwrap();
    assert_eq!(json["ok"], true);
    assert_eq!(json["command"], "read");
    assert_eq!(json["truncated"], true);
    assert!(json["next"].is_null(), "a pipe cannot be read again");
    let data = &json["data"];
    assert!(data["path"].is_null());
    assert_eq!(data["total_lines"], 2000);
    assert_eq!(data["error_lines"], 4);
    assert_eq!(data["error_lines_shown"], 4);
    assert_eq!(data["interrupted"], false);
    let lines = data["lines"].as_array().unwrap();
    let count = |list: &Vec<Value>, of: &dyn Fn(&Value) -> u64| list.iter().map(of).sum::<u64>();
    let shown = count(lines, &|line| line["count"].as_u64().unwrap());
    let left_out = data["left_out"].as_array().unwrap();
    let left_out = count(left_out, &|gap| {
        gap["end"].as_u64().unwrap() - gap["start"].as_u64().unwrap() + 1
    });
    assert_eq!(shown + left_out, 2000);
}

#[test]
fn a_binary_file_is_refused_and_an_odd_byte_is_not() {
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0";
    json_error(&pipe(png, &["--json"]), "binary");
    let output = pipe(b"some text with one odd byte \0 in it\n", &[]);
    assert!(shown(&output).contains("byte \u{fffd} in it"));
}

#[test]
fn encodings_of_windows_programs_are_decoded() {
    let mut utf16 = vec![0xFF, 0xFE];
    utf16.extend(
        "错误 1\r\nend\r\n"
            .encode_utf16()
            .flat_map(u16::to_le_bytes),
    );
    let output = pipe(&utf16, &[]);
    let expected = format!("stdin: 2 lines | utf-16le | {EXIT_CODE_NOTE}\n错误 1\nend\n");
    assert_eq!(shown(&output), expected);
    let output = pipe("\u{feff}text\n".as_bytes(), &[]);
    assert!(shown(&output).ends_with("set\ntext\n"));
}

#[test]
fn what_cannot_be_done_with_a_pipe_is_said() {
    for (args, reason) in [
        (&["-", "-s", "3"][..], "save the output to a file"),
        (&["-", "a.rs"], "give one file"),
        (&["a.log", "b.log", "--log"], "give one file"),
        (&["a.log", "--log", "-n", "3"], "cannot be used with"),
    ] {
        let output = pipe(b"text\n", args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(
            text(&output.stderr).contains(reason),
            "{args:?}: {}",
            text(&output.stderr)
        );
    }
}

fn run_in_bash(script: &str) -> Command {
    // On Windows, a plain `bash` would be the one of WSL.
    let mut command = Command::new(bash().program);
    common::isolate(&mut command);
    let program = Path::new(env!("CARGO_BIN_EXE_ard"));
    command.args(["-c", script]).env("ARD", program);
    command
}

#[test]
fn the_documented_shell_lines_give_the_exit_code_of_the_command() {
    let dir = directory("log_exit_code");
    let run = |script: &str| {
        let output = run_in_bash(script).current_dir(&dir).output().unwrap();
        (output.status.code(), text(&output.stdout).to_owned())
    };
    let (code, out) = run("(echo broken; exit 3) 2>&1 | \"$ARD\"");
    assert_eq!(code, Some(0));
    assert!(out.contains(EXIT_CODE_NOTE));
    let (code, _) = run("set -o pipefail; (echo broken; exit 3) 2>&1 | \"$ARD\"");
    assert_eq!(code, Some(3));
    let (_, out) = run(
        "(echo broken; exit 3) > out.log 2>&1; echo \"exit code $?\"; \"$ARD\" read out.log --log",
    );
    assert_eq!(out, "exit code 3\nout.log: 1 line\n1\tbroken\n");
}

#[test]
fn the_command_is_never_stopped_by_ard() {
    // Even if nobody reads what `ard` prints, and if the output is binary.
    let dir = directory("log_not_stopped");
    for write in ["yes | head -n 200000", "head -c 300000 /dev/zero"] {
        let script = format!("({write}; echo done > finished) | \"$ARD\" 2>/dev/null | head -n 1");
        let output = run_in_bash(&script).current_dir(&dir).output().unwrap();
        assert!(output.status.success());
        assert_eq!(
            fs::read_to_string(dir.join("finished")).unwrap(),
            "done\n",
            "{write}"
        );
        fs::remove_file(dir.join("finished")).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn a_signal_ends_an_endless_stream_with_what_was_read() {
    use std::os::unix::process::ExitStatusExt;

    let mut command = ard(&[]);
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    input
        .write_all(b"still running\nerror: it broke\n")
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    // SAFETY: the child has not been waited for, so the number is still its own.
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    let output = child.wait_with_output().unwrap();
    drop(input);
    assert_eq!(output.status.signal(), Some(libc::SIGTERM));
    let expected = format!(
        "stdin: 2 lines | interrupted before the input ended | {EXIT_CODE_NOTE}\n\
         still running\nerror: it broke\n"
    );
    assert_eq!(text(&output.stdout), expected);
}

#[test]
fn a_log_can_be_read_as_it_was_in_a_commit() {
    let dir = directory("log_in_a_commit");
    fs::write(dir.join("a.log"), test_run()).unwrap();
    let git = |args: &[&str]| {
        let mut command = Command::new("git");
        command
            .current_dir(&dir)
            .args(["-c", "user.name=a", "-c", "user.email=a@b.c"]);
        assert!(
            command.args(args).output().unwrap().status.success(),
            "{args:?}"
        );
    };
    git(&["init", "-q"]);
    git(&["add", "a.log"]);
    git(&["commit", "-qm", "log"]);
    fs::write(dir.join("a.log"), "new\n").unwrap();
    for args in [
        &["HEAD:a.log", "--log"][..],
        &["read", "a.log", "-r", "HEAD", "--log"],
    ] {
        let output = ard(args).current_dir(&dir).output().unwrap();
        let out = shown(&output);
        assert!(out.starts_with("HEAD:a.log: "), "{out}");
        assert!(out.contains("\n1202\t  left: 1\n"), "{out}");
        assert!(out.contains("\nnext: ard read "), "{out}");
    }
}
