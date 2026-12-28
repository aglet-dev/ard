//! `COMMAND | ard search PATTERN`: when standard input is searched, when the
//! current directory is, and that the first line tells which.

mod common;
#[path = "common/shell.rs"]
mod shell;

use std::fs;
use std::io::{PipeReader, PipeWriter, Read, Write, pipe};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use common::{ard, directory, isolate, text};
use serde_json::{Value, json};
use shell::{bash, shells};

/// A directory with one file that has a match.
fn project(name: &str) -> PathBuf {
    let dir = directory(&format!("search_stdin_{name}"));
    fs::write(dir.join("a.txt"), "file 15\nother\n").unwrap();
    dir
}

const IN_FILE: &str = "a.txt\n1:\tfile 15\n";
const HINT: &str = "to search stdin: COMMAND | ard search 15 -\n";

/// A pipe that holds `input` already.
fn filled(input: &[u8]) -> (PipeReader, PipeWriter) {
    let (reader, mut writer) = pipe().unwrap();
    writer.write_all(input).unwrap();
    (reader, writer)
}

/// Runs `ard search` with `args` and all of `input`, however long it is.
fn piped(dir: &Path, input: &[u8], args: &[&str]) -> Output {
    let mut command = ard(&[&["search"], args].concat());
    command.current_dir(dir).stdin(Stdio::piped());
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let input = input.to_vec();
    let writer = std::thread::spawn(move || drop(stdin.write_all(&input)));
    let output = child.wait_with_output().unwrap();
    writer.join().unwrap();
    output
}

/// Exit code, and what was printed on both streams.
fn result(output: &Output) -> (i32, String) {
    let printed = [&output.stdout[..], &output.stderr].concat();
    // Windows quotes differently.
    let printed = text(&printed).replace(['"', '\''], "");
    (output.status.code().unwrap(), printed)
}

fn stdout(output: &Output) -> &str {
    assert_eq!(text(&output.stderr), "");
    assert_eq!(output.status.code(), Some(0));
    text(&output.stdout)
}

fn run_in_bash(dir: &Path, script: &str) -> Command {
    let bash = bash();
    let mut command = Command::new(&bash.program);
    isolate(&mut command);
    command.env("ARD", env!("CARGO_BIN_EXE_ard").replace('\\', "/"));
    command.arg(bash.options).arg(script).current_dir(dir);
    command
}

#[test]
fn a_pipeline_is_searched_however_long_it_takes() {
    let dir = project("pipeline");
    let found = "1 match in stdin\n2:\tx 15\n";
    let search = "\"$ARD\" search 15";
    for (script, expected) in [
        (format!("printf 'a\\nx 15\\n' | {search}"), found),
        (format!("printf 'a\\nx 15\\n' | {search} -"), found),
        // Longer than a program that is no shell would get.
        (
            format!("(echo a; sleep 1.5; echo x 15) | {search}"),
            "1 match in stdin\n2:\tx 15\n",
        ),
        (format!("(sleep 1.5; echo a; echo x 15) | {search}"), found),
        (
            format!("true; printf 'a\\nx 15\\n' | {search}; true"),
            found,
        ),
    ] {
        let output = run_in_bash(&dir, &script).output().unwrap();
        assert_eq!(result(&output), (0, expected.to_owned()), "{script}");
    }
    for (script, code, expected) in [
        ("true", 1, "error: no match for 15: stdin is empty\n"),
        ("echo x", 1, "error: no match for 15 in stdin\n"),
        ("sleep 1", 1, "error: no match for 15: stdin is empty\n"),
    ] {
        let script = format!("{script} | {search}");
        let output = run_in_bash(&dir, &script).output().unwrap();
        assert_eq!(result(&output), (code, expected.to_owned()), "{script}");
    }
}

#[test]
fn a_redirected_file_is_searched() {
    let dir = project("redirected");
    fs::write(dir.join("list"), "a\nx 15\n").unwrap();
    fs::write(dir.join("empty"), "").unwrap();
    let output = run_in_bash(&dir, "\"$ARD\" search 15 < list").output();
    let found = "1 match in stdin\n2:\tx 15\n".to_owned();
    assert_eq!(result(&output.unwrap()), (0, found.clone()));
    let mut command = ard(&["search", "15"]);
    let file = fs::File::open(dir.join("list")).unwrap();
    let output = command.current_dir(&dir).stdin(file).output().unwrap();
    assert_eq!(result(&output), (0, found));
}

/// Programs that run commands often leave a pipe there that nobody writes to.
#[test]
fn a_pipe_without_anything_in_it_does_not_block_the_search() {
    let dir = project("idle");
    let (reader, writer) = pipe().unwrap();
    let start = Instant::now();
    let search = || {
        let mut command = ard(&["search", "15"]);
        command.current_dir(&dir).stdin(reader.try_clone().unwrap());
        result(&command.output().unwrap())
    };
    let expected = format!("1 match in 1 file | stdin not read\n{IN_FILE}");
    assert_eq!(search(), (0, expected.clone()));
    // Nor does one that another process is reading from.
    let mut other = reader.try_clone().unwrap();
    let other = std::thread::spawn(move || other.read(&mut [0]).unwrap());
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(search(), (0, expected));
    assert!(start.elapsed() < Duration::from_secs(10));
    drop(writer);
    assert_eq!(other.join().unwrap(), 0);
    let expected = format!("1 match in 1 file | stdin was empty\n{IN_FILE}");
    assert_eq!(search(), (0, expected));
}

#[test]
fn input_of_a_program_that_is_no_shell_is_searched() {
    let dir = project("program");
    // It does not matter that the pipe stays open for a while.
    let (reader, writer) = filled(b"a\nx 15\n");
    let closer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(600));
        drop(writer);
    });
    let mut command = ard(&["search", "15"]);
    let output = command.current_dir(&dir).stdin(reader).output().unwrap();
    closer.join().unwrap();
    let expected = "1 match in stdin\n2:\tx 15\n".to_owned();
    assert_eq!(result(&output), (0, expected));
}

/// Told where it cannot be known whether the input is meant.
const UNCLEAR: &str = "error: unclear what to search: standard input also belongs to the loop, \
                       function, script or other shell code around this command\n\
                       to search what is left of that input: ard search 15 -\n\
                       to search the current directory: ard search 15 .\n";

/// A program may have given it to a shell for something else.
#[test]
fn what_the_parent_process_has_is_not_taken() {
    let dir = project("shared");
    let unread = format!("1 match in 1 file | stdin not read\n{IN_FILE}");
    let script = "\"$ARD\" search 15 2>&1; cat";
    let (reader, writer) = filled(b"the rest\n");
    drop(writer);
    let mut command = run_in_bash(&dir, script);
    let output = command.stdin(reader).output().unwrap();
    let (code, printed) = result(&output);
    // On Windows, it cannot be told whether something is in the pipe of a
    // program that Git Bash passes on, but it is not read either.
    let expected = if cfg!(windows) { &unread } else { UNCLEAR };
    let printed = printed.replace(HINT, "");
    assert_eq!((code, printed), (0, format!("{expected}the rest\n")));

    // Agents leave a pipe that nobody writes to, or that was closed.
    let (reader, writer) = pipe().unwrap();
    let search = || {
        let mut command = run_in_bash(&dir, "cd . && \"$ARD\" search 15; exit $?");
        let output = command.stdin(reader.try_clone().unwrap()).output();
        result(&output.unwrap())
    };
    let start = Instant::now();
    assert_eq!(search(), (0, unread));
    assert!(start.elapsed() < Duration::from_secs(5));
    drop(writer);
    let (code, printed) = search();
    let printed = printed.replace(" | stdin was empty", "");
    assert_eq!(
        (code, printed),
        (0, format!("1 match in 1 file\n{IN_FILE}"))
    );
}

/// A search of the directory would look like an answer about the input.
#[cfg(unix)]
#[test]
fn input_of_a_group_of_commands_is_unclear() {
    let dir = project("groups");
    fs::write(dir.join("list"), "x 15\n").unwrap();
    fs::write(dir.join("search.sh"), "\"$ARD\" search 15\n").unwrap();
    let search = "\"$ARD\" search 15";
    let found = "1 match in stdin\n1:\tx 15\n".to_owned();
    let mut names = Vec::new();
    let shells = shells();
    for shell in shells.iter().filter(|shell| shell.options == "-c") {
        let name = shell.program.file_name().unwrap().to_str().unwrap();
        names.push(name);
        let run = |script: &str| {
            let mut command = Command::new(&shell.program);
            isolate(&mut command);
            command.env("ARD", env!("CARGO_BIN_EXE_ard"));
            command.arg("-c").arg(script).current_dir(&dir);
            result(&command.stdin(Stdio::null()).output().unwrap())
        };
        for script in [
            format!("echo x 15 | {{ {search}; }}"),
            format!("echo x 15 | if true; then {search}; fi"),
            format!("echo x 15 | while read name; do {search}; done; exit 2"),
            format!("look() {{ {search}; }}; echo x 15 | look"),
            format!("echo x 15 | (cd .; {search}; exit $?)"),
            format!("(sleep 1; echo x 15) | {{ {search}; }}"),
            format!("(sleep 1; echo x 15) | {{ (cd .; {search}; exit $?); }}"),
            format!("echo x 15 | {name} search.sh"),
            format!("{{ {search}; }} < list"),
            format!("while read name; do {search}; done < list; exit 2"),
            // Nothing is left in these, or was ever there.
            format!("true | {{ sleep 0.3; {search}; }}"),
            format!("true | {{ sleep 0.3; (cd .; {search}; exit $?); }}"),
            format!("look() {{ sleep 0.3; {search}; }}; true | look"),
        ] {
            let printed = run(&script);
            // Some shells put the last command in the place of the group, so that
            // its input is for that one alone.
            let nothing = "error: no match for 15: stdin is empty\n".to_owned();
            let is_direct = name != "bash" && [(0, found.clone()), (1, nothing)].contains(&printed);
            if !is_direct {
                let expected = (2, UNCLEAR.to_owned());
                assert_eq!(printed, expected, "{name}: {script}");
            }
        }
        // Said clearly, it is done.
        for script in [
            format!("echo x 15 | {{ {search} -; }}"),
            format!("echo x 15 | if true; then {search} -; fi"),
        ] {
            assert_eq!(run(&script), (0, found.clone()), "{name}: {script}");
        }
        let script = format!("echo x 15 | {{ {search} .; }}");
        let plain = format!("1 match in 1 file\n{IN_FILE}");
        fs::remove_file(dir.join("list")).unwrap();
        fs::remove_file(dir.join("search.sh")).unwrap();
        assert_eq!(run(&script), (0, plain), "{name}: {script}");
        let script = format!("echo x 15 | {{ {search} -r; }}");
        let unread = format!("1 match in 1 file | stdin not read\n{IN_FILE}{HINT}");
        assert_eq!(run(&script), (0, unread), "{name}: {script}");
        fs::write(dir.join("list"), "x 15\n").unwrap();
        fs::write(dir.join("search.sh"), "\"$ARD\" search 15\n").unwrap();
    }
    eprintln!("tested with {names:?}");
}

/// Agents close the input of a command, or leave it open without a word. What a
/// shell does with other descriptors must not look like a pipeline.
#[cfg(unix)]
#[test]
fn a_shell_with_empty_input_searches_the_directory() {
    let dir = project("empty_input");
    let search = "\"$ARD\" search 15";
    let shells = shells();
    for shell in shells.iter().filter(|shell| shell.options == "-c") {
        for script in [
            format!("cd . && {search}; exit $?"),
            format!("look() {{ {search}; }}; look 2>&1; exit $?"),
            format!("{{ {search}; }} 2>/dev/null; exit $?"),
            format!("(cd .; {search}; exit $?)"),
            format!("exec 7<a.txt; {search}; exit $?"),
            format!("true | true; {search}; exit $?"),
            format!("found=$({search}; exit $?) && echo \"$found\""),
            format!("found=$({search}) && echo \"$found\""),
            format!("cat a.txt | cat >/dev/null; if true; then {search}; fi; exit $?"),
        ] {
            for is_open in [true, false] {
                let (reader, writer) = pipe().unwrap();
                let writer = is_open.then_some(writer);
                let mut command = Command::new(&shell.program);
                isolate(&mut command);
                command.env("ARD", env!("CARGO_BIN_EXE_ard"));
                command.arg("-c").arg(&script).current_dir(&dir);
                let printed = result(&command.stdin(reader).output().unwrap());
                drop(writer);
                let note = match is_open {
                    true => "stdin not read",
                    false => "stdin was empty",
                };
                let expected = format!("1 match in 1 file | {note}\n{IN_FILE}");
                let name = shell.program.display();
                assert_eq!(printed, (0, expected), "{name}: {script}");
            }
        }
    }
}

/// Some programs leave descriptors open for the commands that they run.
#[cfg(unix)]
#[test]
fn descriptors_of_the_program_above_are_not_those_of_the_shell() {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;

    let dir = project("descriptors");
    let search = "\"$ARD\" search 15; exit $?";
    let empty = format!("1 match in 1 file | stdin was empty\n{IN_FILE}");
    let shells = shells();
    // Nor are those that the shell opens for the next command.
    let (stdin, writer) = pipe().unwrap();
    drop(writer);
    let script = "cat <(sleep 0.2; \"$ARD\" search 15; exit $?) <(true) >found; cat found";
    let output = run_in_bash(&dir, script).stdin(stdin).output().unwrap();
    assert_eq!(result(&output), (0, empty.clone()));
    fs::remove_file(dir.join("found")).unwrap();
    for shell in shells.iter().filter(|shell| shell.options == "-c") {
        for (script, expected) in [
            (format!("cd . && {search}"), (0, empty.clone())),
            (
                format!("true | {{ sleep 0.2; {search}; }}"),
                (2, UNCLEAR.to_owned()),
            ),
        ] {
            let (other, _writer) = pipe().unwrap();
            let (stdin, writer) = pipe().unwrap();
            drop(writer);
            let mut command = Command::new(&shell.program);
            isolate(&mut command);
            command.env("ARD", env!("CARGO_BIN_EXE_ard"));
            command.arg("-c").arg(&script).current_dir(&dir);
            let number = other.as_raw_fd();
            // SAFETY: dup2 may be called between fork and exec.
            unsafe {
                command.pre_exec(move || {
                    for target in [10, 12, 60] {
                        libc::dup2(number, target);
                    }
                    Ok(())
                });
            }
            let printed = result(&command.stdin(stdin).output().unwrap());
            let name = shell.program.display();
            assert_eq!(printed, expected, "{name}: {script}");
        }
    }
}

/// The script goes on, and none of its lines is taken for input.
#[cfg(unix)]
#[test]
fn a_script_that_a_shell_reads_searches_the_directory() {
    let dir = project("scripts");
    let unread = format!("1 match in 1 file | stdin not read\n{IN_FILE}{HINT}");
    let has_zsh = shells().iter().any(|shell| shell.program.ends_with("zsh"));
    let zsh = has_zsh.then_some("zsh");
    let names = ["bash", "bash -s", "bash -e -o pipefail"];
    for shell in names.into_iter().chain(zsh) {
        for search in ["\"$ARD\" search 15", "(cd .; \"$ARD\" search 15)"] {
            let script = format!("printf '%s\\n' '{search}' 'echo done' | {shell}");
            let output = run_in_bash(&dir, &script).output().unwrap();
            let expected = format!("{unread}done\n");
            assert_eq!(result(&output), (0, expected), "{script}");
        }
        // A pipeline inside of it is one like any other.
        let inner = "echo x 15 | { \"$ARD\" search 15; }; echo done";
        let script = format!("printf '%s\\n' '{inner}' | {shell} 2>&1");
        let output = run_in_bash(&dir, &script).output().unwrap();
        let is_told = result(&output).1.starts_with(UNCLEAR);
        assert!(is_told, "{script}: {:?}", result(&output));
    }
}

/// The system may list the shell that runs it as `check.sh`.
#[cfg(unix)]
#[test]
fn a_pipeline_in_an_executable_script_is_one_as_well() {
    use std::os::unix::fs::PermissionsExt;

    let dir = project("executable");
    let path = dir.join("check.sh");
    let script = "#!/bin/sh\n(sleep 1; echo x 15) | \"$ARD\" search 15\n";
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    let output = run_in_bash(&dir, "./check.sh").output().unwrap();
    let expected = "1 match in stdin\n1:\tx 15\n".to_owned();
    assert_eq!(result(&output), (0, expected));
}

/// `timeout` passes its input on to one command.
#[cfg(target_os = "linux")]
#[test]
fn a_wrapper_does_not_hide_the_pipeline() {
    let dir = project("wrapper");
    for wrapper in ["timeout 20", "env A=1", "timeout 20 timeout 19"] {
        let script = format!("(sleep 1; echo x 15) | {wrapper} \"$ARD\" search 15");
        let output = run_in_bash(&dir, &script).output().unwrap();
        let expected = "1 match in stdin\n1:\tx 15\n".to_owned();
        assert_eq!(result(&output), (0, expected), "{script}");
    }
}

#[cfg(unix)]
#[test]
fn sockets_are_treated_like_pipes() {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;

    let dir = project("sockets");
    let search = |stdin: UnixStream| {
        let mut command = ard(&["search", "15"]);
        command.current_dir(&dir).stdin(OwnedFd::from(stdin));
        result(&command.output().unwrap())
    };
    let (stdin, mut other) = UnixStream::pair().unwrap();
    let expected = format!("1 match in 1 file | stdin not read\n{IN_FILE}");
    assert_eq!(search(stdin.try_clone().unwrap()), (0, expected));
    other.write_all(b"x 15\n").unwrap();
    drop(other);
    let expected = "1 match in stdin\n1:\tx 15\n".to_owned();
    assert_eq!(search(stdin), (0, expected));
}

#[cfg(windows)]
#[test]
fn the_shells_of_windows_make_pipelines_too() {
    use std::os::windows::process::CommandExt;

    let dir = project("windows_shells");
    let program = Path::new(env!("CARGO_BIN_EXE_ard")).parent().unwrap();
    let mut path = vec![program.to_owned()];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let path = std::env::join_paths(path).unwrap();
    let run = |shell: &str, script: &str, stdin: Stdio| {
        let mut command = Command::new(shell);
        isolate(&mut command);
        if shell == "cmd" {
            command.raw_arg(format!("/D /S /C \"{script}\""));
        } else {
            command.args(["-NoProfile", "-Command", script]);
        }
        command.current_dir(&dir).env("PATH", &path).stdin(stdin);
        let (code, printed) = result(&command.output().unwrap());
        (code, printed.replace("\r\n", "\n"))
    };
    let slow_cmd = "(ping -n 3 127.0.0.1 >nul & echo x 15) | ard search 15";
    let slow_powershell = "& { Start-Sleep 2; 'x 15' } | ard search 15";
    for (shell, script) in [
        ("cmd", "echo x 15 | ard search 15"),
        ("cmd", slow_cmd),
        ("powershell", "'x 15' | ard search 15"),
        ("powershell", slow_powershell),
        ("pwsh", slow_powershell),
    ] {
        let (code, printed) = run(shell, script, Stdio::null());
        let first = printed.lines().next();
        assert_eq!(
            (code, first),
            (0, Some("1 match in stdin")),
            "{shell}: {script}\n{printed}"
        );
    }
    // The input of the shell is not that of the command.
    for shell in ["cmd", "powershell"] {
        let (reader, writer) = pipe().unwrap();
        let (code, printed) = run(shell, "ard search 15", reader.into());
        drop(writer);
        let first = printed.lines().next();
        assert_eq!(
            (code, first),
            (0, Some("1 match in 1 file | stdin not read")),
            "{shell}\n{printed}"
        );
    }
}

#[test]
fn a_path_wins_and_a_dash_adds_standard_input() {
    let dir = project("paths");
    let input = b"x 15\n";
    let only_file = format!("1 match in 1 file\n{IN_FILE}");
    for args in [&["15", "a.txt"][..], &["15", "."]] {
        assert_eq!(stdout(&piped(&dir, input, args)), only_file, "{args:?}");
    }
    let output = piped(&dir, input, &["15", "a.txt", "-"]);
    let both = format!("2 matches in 2 files\n{IN_FILE}<stdin>\n1:\tx 15\n");
    assert_eq!(stdout(&output), both);
    let output = piped(&dir, input, &["-c", "-e", "15", "-", "a.txt"]);
    assert_eq!(
        stdout(&output),
        "2 matches in 2 files\n<stdin>:1\na.txt:1\n"
    );
    // A file of that name needs a directory.
    fs::write(dir.join("-"), "dash 15\n").unwrap();
    let output = piped(&dir, input, &["15", "./-"]);
    assert_eq!(stdout(&output), "1 match in 1 file\n./-\n1:\tdash 15\n");
}

#[test]
fn options_for_directories_mean_the_directory() {
    let dir = project("directory_options");
    let expected = format!("1 match in 1 file | stdin not read\n{IN_FILE}{HINT}");
    for args in [
        &["-r"][..],
        &["-rn"],
        &["-R"],
        &["-g", "*.txt"],
        &["--include=*.txt"],
        &["-t", "txt"],
        &["-T", "rust"],
        &["--hidden"],
        &["-u"],
        &["--max-depth", "1"],
    ] {
        let (reader, _writer) = filled(b"x 15\n");
        let mut command = ard(&[&["search", "15"], args].concat());
        let output = command.current_dir(&dir).stdin(reader).output().unwrap();
        assert_eq!(result(&output), (0, expected.clone()), "{args:?}");
    }
    // Errors do not have the first line that tells.
    let (reader, _writer) = filled(b"x\n");
    let mut command = ard(&["search", "nowhere", "-r"]);
    let output = command.current_dir(&dir).stdin(reader).output().unwrap();
    let expected = "error: no match for nowhere\nthe current directory was searched and not \
                    stdin, which this does: COMMAND | ard search nowhere -\n";
    assert_eq!(result(&output), (1, expected.to_owned()));
}

fn sample() -> String {
    let line = |n: usize| match n % 50 {
        3 => format!("Hit {n} and hit\n"),
        20 => "\n".to_owned(),
        21 => format!("漢字 hits {n}\r\n"),
        40 => format!("{}hit {n}{}\n", "a".repeat(700), "b".repeat(700)),
        _ => format!("line {n}\n"),
    };
    (1..=2000).map(line).collect()
}

/// The first line without what differs, and the rest.
fn parts(printed: &str) -> (String, String) {
    let (header, body) = printed.split_once('\n').unwrap();
    (header.replace("1 file", "stdin"), body.to_owned())
}

#[test]
fn the_same_is_found_as_in_a_file_with_that_content() {
    let dir = project("same");
    let sample = sample();
    fs::write(dir.join("FILE"), &sample).unwrap();
    let all = ["-m", "9999", "--max-chars", "999999"];
    for options in [
        &["hit"][..],
        &["hit", "-i"],
        &["hit", "-v"],
        &["hit", "-w"],
        &["hits 21", "-x"],
        &["^$"],
        &["hit", "-o"],
        &["hit", "-io"],
        &["hit", "-F"],
        &["hit", "-A", "2", "-B", "1"],
        &["hit", "-C", "3"],
        &["hit", "-W"],
        &["hit", "-N"],
        &["-e", "Hit 3 ", "-e", "漢字"],
        &["hit", "-m", "3"],
        &["hit", "-C", "2", "--max-chars", "300"],
        &["hit", "--max-line-len", "20", "-m", "4"],
        &["hit", "--skip", "70", "-m", "100"],
    ] {
        let has_limits = options
            .iter()
            .any(|arg| arg.starts_with("--max") || *arg == "-m");
        let limits = if has_limits { &[][..] } else { &all };
        let args = [options, limits].concat();
        let of_file = piped(&dir, b"", &[&args[..], &["FILE"]].concat());
        let of_stdin = piped(&dir, sample.as_bytes(), &[&args[..], &["-"]].concat());
        assert_eq!(of_file.status.code(), of_stdin.status.code(), "{args:?}");
        if of_file.status.code() != Some(0) {
            continue;
        }
        let (header, body) = parts(stdout(&of_file));
        let (own_header, own_body) = parts(stdout(&of_stdin));
        assert_eq!(own_header, header, "{args:?}");
        let body = body.strip_prefix("FILE\n").unwrap();
        // The commands for the rest are the same once the output is saved.
        let commands = |body: &str| {
            let is_command = |line: &&str| line.contains(": ") && !line.contains('\t');
            let lines: Vec<_> = body.lines().filter(is_command).map(str::to_owned).collect();
            lines
        };
        let code = |body: &str| {
            let lines: Vec<_> = body.lines().filter(|line| line.contains('\t')).collect();
            lines.join("\n")
        };
        assert_eq!(code(&own_body), code(body), "{args:?}");
        let (own, expected) = (commands(&own_body), commands(body));
        assert_eq!(own.is_empty(), expected.is_empty(), "{args:?}");
        if let Some(first) = expected.first() {
            let (_, command) = first.split_once(": ").unwrap();
            let expected = format!("a pipe is read only once; to go on: COMMAND > FILE; {command}");
            assert_eq!(own[0], expected, "{args:?}");
        }
    }
}

#[test]
fn the_way_to_go_on_works_as_it_stands() {
    let dir = project("go_on");
    fs::write(dir.join("log"), sample()).unwrap();
    let output = run_in_bash(&dir, "cat log | \"$ARD\" search hit -m 30").output();
    let output = output.unwrap();
    let printed = stdout(&output);
    assert!(
        printed.starts_with("matches 1-30 of 120 in stdin | truncated\n"),
        "{printed}"
    );
    let (_, hint) = printed.rsplit_once("to go on: ").unwrap();
    let hint = hint.lines().next().unwrap();
    let script = hint
        .replace("COMMAND", "cat log")
        .replace("; ard ", "; \"$ARD\" ");
    let output = run_in_bash(&dir, &script).output().unwrap();
    let next = stdout(&output);
    assert!(
        next.starts_with("matches 31-60 of 120 in 1 file | truncated\nFILE\n"),
        "{next}"
    );
}

#[test]
fn lists_and_quiet_searches_take_standard_input_too() {
    let dir = project("lists");
    let input = "a 15\nb\n15\n".as_bytes();
    for (options, code, expected) in [
        (&["15", "-", "-l"][..], 0, "2 matches in stdin\n<stdin>\n"),
        (&["15", "-", "-c"], 0, "2 matches in stdin\n<stdin>:2\n"),
        (&["15", "-", "-cv"], 0, "1 match in stdin\n<stdin>:1\n"),
        (&["x", "-", "-L"], 0, "stdin without a match\n<stdin>\n"),
        (
            &["15", "-", "-L"],
            1,
            "error: no file without a match for 15 in stdin\n",
        ),
        (&["15", "-", "-q"], 0, ""),
        (&["x", "-", "-q"], 1, ""),
        (&["x", "-", "-qv"], 0, ""),
    ] {
        let output = piped(&dir, input, options);
        let expected = (code, expected.to_owned());
        assert_eq!(result(&output), expected, "{options:?}");
    }
}

/// As in `tail -f log | grep -q ready`.
#[test]
fn a_quiet_search_ends_with_the_first_match() {
    let dir = project("quiet");
    let (reader, writer) = filled(b"starting\nready\n");
    let mut command = ard(&["search", "-q", "ready"]);
    let output = command.current_dir(&dir).stdin(reader).output().unwrap();
    drop(writer);
    assert_eq!(result(&output), (0, String::new()));
}

#[test]
fn a_pattern_for_grep_gets_its_hint_from_one_pass() {
    let dir = project("grep_syntax");
    let input = b"foo\nbar\nx\n";
    let output = piped(&dir, input, &[r"foo\|bar", "-"]);
    let hint = "\\| is a literal | here, and a plain | means or; ";
    let expected = format!(
        "error: no match for foo\\|bar in stdin\n{hint}this finds 2 matching lines: \
         COMMAND | ard search foo|bar -\n"
    );
    assert_eq!(result(&output), (1, expected));
    for option in ["-v", "-L", "-q", "-qv"] {
        let output = piped(&dir, input, &[r"foo\|bar", "-", option]);
        let (code, printed) = result(&output);
        assert_eq!(code, 2, "{option}: {printed}");
        assert!(
            printed.contains("COMMAND | ard search foo|bar -"),
            "{option}: {printed}"
        );
    }
    // Here the pattern is meant as it is.
    let output = piped(&dir, b"a|b\nc\n", &[r"a\|b", "-", "-v"]);
    assert_eq!(result(&output), (0, "1 match in stdin\n2:\tc\n".to_owned()));
}

#[test]
fn json_tells_what_was_searched() {
    let dir = project("json");
    let parse = |output: &Output| -> Value { serde_json::from_str(stdout(output)).unwrap() };
    let output = piped(&dir, b"x 15\n15\n", &["15", "-", "-m", "1", "--json"]);
    let json = parse(&output);
    assert_eq!(json["data"]["path"], "-");
    assert_eq!(json["data"]["paths"], json!(["-"]));
    assert_eq!(json["data"]["files"][0]["path"], "-");
    assert_eq!(json["data"]["total_matches"], 2);
    assert_eq!(json["truncated"], true);
    // There is no command that could print the rest of a pipe.
    assert_eq!(json["next"], Value::Null);
    assert_eq!(json["data"].get("stdin"), None);

    let (reader, writer) = filled(b"x 15\n");
    let search = |reader: &PipeReader, args: &[&str]| {
        let mut command = ard(&[&["search", "15", "--json", "-r"], args].concat());
        command.current_dir(&dir).stdin(reader.try_clone().unwrap());
        parse(&command.output().unwrap())
    };
    for args in [&[][..], &["-l"]] {
        let json = search(&reader, args);
        assert_eq!(json["data"]["path"], ".");
        assert_eq!(json["data"]["stdin"], "not_read");
    }
    drop(writer);
    let mut command = ard(&["search", "15"]);
    command.current_dir(&dir).stdin(reader.try_clone().unwrap());
    // Reads what is there, so that the pipe is empty for the next one.
    assert!(stdout(&command.output().unwrap()).contains("in stdin\n"));
    let mut command = ard(&["search", "15", "--json"]);
    let output = command.current_dir(&dir).stdin(reader).output().unwrap();
    assert_eq!(parse(&output)["data"]["stdin"], "empty");
}

#[test]
fn binary_input_is_an_error() {
    let dir = project("binary");
    let bytes: Vec<u8> = (0..6000_u32).map(|n| (n % 5) as u8).collect();
    let output = piped(&dir, &bytes, &["15", "-"]);
    let expected = "error: standard input is binary data, not text\n".to_owned();
    assert_eq!(result(&output), (2, expected));
}

#[cfg(unix)]
#[test]
fn a_signal_ends_an_endless_stream_with_what_was_found() {
    use std::os::unix::process::ExitStatusExt;

    let dir = project("signal");
    let (reader, writer) = filled(b"x 15\n");
    let mut command = ard(&["search", "15"]);
    command.current_dir(&dir).stdin(reader);
    let child = command.stdout(Stdio::piped()).spawn().unwrap();
    std::thread::sleep(Duration::from_millis(700));
    // SAFETY: the child has not been waited for, so the number is still its own.
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    let output = child.wait_with_output().unwrap();
    drop(writer);
    assert_eq!(output.status.signal(), Some(libc::SIGTERM));
    let expected = "1 match in stdin | interrupted before the input ended\n1:\tx 15\n";
    assert_eq!(text(&output.stdout), expected);
}
