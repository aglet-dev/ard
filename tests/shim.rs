//! The shims in real shells, against the real system commands.

mod common;
#[path = "common/shell.rs"]
mod shell;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::Path;

use common::{ard, directory, json_error, text};
use shell::{CAPTURES, Capture, Captured, Entry, Sandbox, Shell, bash, collect, shells};

/// How the header of a file named `t` with one line starts.
const ENHANCED: &str = "t:1 of 1\n";

fn entries_of(shell: &Shell) -> &'static [Entry] {
    if shell.is_bash() {
        &[Entry::Exec, Entry::BashEnv]
    } else {
        &[Entry::Exec]
    }
}

/// `path_helper` in the startup files of login shells puts the system's
/// directories before all others, and only bash has BASH_ENV to correct that.
/// The shims are not found then, which is safe.
fn loses_path(shell: &Shell) -> bool {
    cfg!(target_os = "macos") && shell.options == "-lc" && !shell.is_bash()
}

#[test]
fn only_output_that_goes_straight_to_the_agent_is_enhanced() {
    let sandbox = Sandbox::new("matrix");
    sandbox.write("t", "secret\n");
    sandbox.script("s.sh", "#!/bin/bash\ncat t\n");
    sandbox.script("subst.sh", "#!/bin/bash\nx=$(cat t)\necho \"[$x]\"\n");
    let direct = [
        "cat t",
        "cd . && cat t",
        "cat t; true",
        "cat t 2>&1",
        "cat t 2>/dev/null",
        "(cat t)",
        "{ cat t; }",
        "cat t & wait",
        "if cat t; then :; fi",
        "for i in 1; do cat t; done",
        "./s.sh",
        "bash s.sh",
        "bash -c 'bash s.sh'",
        "sh -c 'cat t'",
        "env cat t",
        "echo t | xargs cat",
        "exec 5>&1; x=$(cat t >&5)",
        "false || sed -n 1p t",
        "head -n 5 t",
        "tail -n 5 t",
    ];
    let indirect = [
        "cat t | cat",
        "cat t | cat | cat",
        "cat t 2>&1 | cat",
        "cat t > o; cat < o",
        "cat t >> o2; cat < o2",
        "x=$(cat t); echo \"$x\"",
        "x=`cat t`; echo \"$x\"",
        "echo \"$(cat t)\"",
        "./s.sh | cat",
        "bash s.sh | cat",
        "./s.sh > o3; cat < o3",
        "x=$(./s.sh); echo \"$x\"",
        "{ cat t; echo; } | cat",
        "(cat t) | cat",
        "./subst.sh",
        "bash -c 'x=$(bash -c \"cat t\"); echo \"$x\"'",
        "cat < <(cat t)",
        "cat <(cat t)",
        "while read -r l; do echo \"$l\"; done < <(cat t)",
        "env -i PATH=\"$PATH\" cat t",
        "ARD_PASSTHROUGH=1 cat t",
        "ARD_STDOUT_ID= cat t",
        "ARD_STDOUT_ID=1:2:3 cat t",
        "cat t | tee /dev/null",
    ];
    // Runs of every combination, spread over the processors.
    let mut runs = Vec::new();
    for shell in shells() {
        for entry in entries_of(&shell) {
            for capture in CAPTURES {
                for (scripts, expected) in [(&direct[..], true), (&indirect[..], false)] {
                    for script in scripts {
                        // bash below such a shell finds them again.
                        let runs_bash = script.contains("bash") || script.contains("./");
                        let expected = expected && (runs_bash || !loses_path(&shell));
                        runs.push((shell.clone(), *entry, *capture, *script, expected));
                    }
                }
            }
        }
    }
    let is_plain_sh = |shell: &Shell| shell.program.ends_with("sh");
    runs.retain(|(shell, _, _, script, _)| !is_plain_sh(shell) || !script.contains("<("));
    let failures = in_parallel(&runs, |(shell, entry, capture, script, expected)| {
        // Runs share the directory, so that each needs files of its own.
        let own = format!("o-{:?}-{entry:?}-{capture:?}", shell.program.file_name());
        let own = own.replace(|c: char| !c.is_alphanumeric(), "") + shell.options;
        let script = script.replace(" o", &format!(" {own}"));
        let result = collect(&mut sandbox.command(Some(*entry), shell, &script), *capture);
        let enhanced = result.stdout.contains(ENHANCED);
        let correct = enhanced == *expected && result.stdout.contains("secret");
        (!correct).then(|| format!("{shell:?} {entry:?} {capture:?} {script}: {result:?}"))
    });
    println!("{} runs, {} wrong", runs.len(), failures.len());
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn in_parallel<T: Sync, R: Send>(items: &[T], run: impl Fn(&T) -> Option<R> + Sync) -> Vec<R> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, |count| count.get());
    std::thread::scope(|scope| {
        let work = || {
            let mut results = Vec::new();
            loop {
                let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(item) = items.get(index) else {
                    return results;
                };
                results.extend(run(item));
            }
        };
        let threads: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        let results = threads.into_iter().map(|thread| thread.join().unwrap());
        results.flatten().collect()
    })
}

/// Only `bash -c` marks the output of an agent. A script may be running inside
/// a pipeline whose shell does not read BASH_ENV.
#[test]
fn a_script_started_by_another_shell_is_not_an_entry_point() {
    let sandbox = Sandbox::new("other_shell");
    sandbox.write("t", "secret\n");
    sandbox.script("s.sh", "#!/bin/bash\ncat t\n");
    // On Windows, the last one is without the wrapper, which starts bash.
    let bash = shells().into_iter().rfind(Shell::is_bash).unwrap();
    let sh = Shell {
        program: bash.program.with_file_name(program("sh")),
        options: "-c",
    };
    for script in ["./s.sh | cat", "x=$(./s.sh); echo \"$x\"", "./s.sh"] {
        let mut command = sandbox.command(Some(Entry::BashEnv), &sh, script);
        let result = collect(&mut command, Capture::TwoPipes);
        assert_eq!(result.stdout, "secret\n", "{script}");
    }
}

/// Unix reuses the numbers of files and pipes, so a process that outlives its
/// command must not rely on them.
#[cfg(unix)]
#[test]
fn a_process_that_outlives_its_command_runs_the_system_commands() {
    let sandbox = Sandbox::new("outlives");
    sandbox.write("t", "secret\n");
    let script = "(exec >late 2>&1; sleep 1; cat t; echo done) & echo $ARD_STDOUT_ID";
    let result = sandbox.run(Some(Entry::Exec), Capture::File, script);
    let recorded = result.stdout.trim().to_owned();
    assert_eq!(recorded.split(':').count(), 3, "{recorded}");
    let late = sandbox.work().join("late");
    let wait = std::time::Instant::now();
    while !fs::read_to_string(&late).is_ok_and(|text| text.contains("done")) {
        assert!(wait.elapsed().as_secs() < 20);
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(fs::read_to_string(&late).unwrap(), "secret\ndone\n");

    // The same record, with an output that has the recorded number.
    let mut command = sandbox.command(None, &bash(), "cat t");
    let file = shell::temporary_file();
    let (volume, number) = {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata().unwrap();
        (metadata.dev(), metadata.ino())
    };
    let ended = recorded.rsplit(':').next().unwrap();
    for (process, expected) in [(ended, false), (&*std::process::id().to_string(), true)] {
        let path = std::env::var_os("PATH").unwrap();
        let directories = [sandbox.shims.clone()].into_iter();
        let path = std::env::join_paths(directories.chain(std::env::split_paths(&path)));
        command.env("PATH", path.unwrap());
        command.env("ARD_STDOUT_ID", format!("{volume}:{number}:{process}"));
        file.set_len(0).unwrap();
        command.stdout(file.try_clone().unwrap());
        assert!(command.status().unwrap().success());
        let mut output = String::new();
        let mut reader = file.try_clone().unwrap();
        std::io::Seek::rewind(&mut reader).unwrap();
        std::io::Read::read_to_string(&mut reader, &mut output).unwrap();
        assert_eq!(output.contains(ENHANCED), expected, "{process}: {output}");
    }
}

/// Every file below the directory with its content.
fn snapshot(dir: &Path) -> BTreeMap<OsString, Vec<u8>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            for (name, content) in snapshot(&path) {
                files.insert(path.join(name).into(), content);
            }
            files.insert(path.into(), Vec::new());
        } else {
            // Reading a named pipe would wait forever.
            let is_file = fs::metadata(entry.path()).is_ok_and(|metadata| metadata.is_file());
            let content = is_file.then(|| fs::read(entry.path()).unwrap());
            files.insert(path.into(), content.unwrap_or_default());
        }
    }
    files
}

fn fill(sandbox: &Sandbox) {
    let work = sandbox.work();
    fs::remove_dir_all(&work).unwrap();
    fs::create_dir_all(work.join("src/deep")).unwrap();
    let numbered: String = (1..=30).map(|n| format!("line {n} foo\n")).collect();
    sandbox.write("t", &numbered);
    sandbox.write("a", "foo\nbar\nfoo(\nfoo|bar\n/usr/lib\n");
    sandbox.write("b", "no line break at the end: foo");
    sandbox.write("crlf", "foo\r\nbar\r\n");
    sandbox.write("empty", "");
    sandbox.write("binary", b"foo\0bar\nfoo\n");
    sandbox.write("latin", b"caf\xe9 foo\n");
    sandbox.write("patterns", "foo\nbar\n");
    sandbox.write("src/one.rs", "fn foo() {}\n");
    sandbox.write("src/deep/two.rs", "fn bar() { foo() }\n");
    sandbox.write("-dash", "foo\n");
    sandbox.write("with space", "foo\n");
    sandbox.script("script.sh", "#!/bin/bash\ncat t\ncat a b\n");
    sandbox.script("fails.sh", "#!/bin/bash\ncat t\nexit 7\n");
}

/// Checks that every script does the same with the shims as without.
fn assert_same(name: &str, scripts: &[&str]) {
    let shells = shells();
    // Each combination has a directory of its own, so that they can run at the
    // same time.
    let mut combinations = Vec::new();
    for shell in [&shells[0], shells.last().unwrap()] {
        for capture in [Capture::TwoPipes, Capture::Merged, Capture::File] {
            let sandbox = Sandbox::new(&format!("{name}{}", combinations.len()));
            combinations.push((sandbox, shell, capture));
        }
    }
    let failures = in_parallel(&combinations, |(sandbox, shell, capture)| {
        let differences = scripts
            .iter()
            .filter_map(|script| difference(sandbox, shell, *capture, script));
        let differences: Vec<_> = differences.collect();
        (!differences.is_empty()).then(|| differences.join("\n"))
    });
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn difference(sandbox: &Sandbox, shell: &Shell, capture: Capture, script: &str) -> Option<String> {
    let run = |entry| {
        fill(sandbox);
        let result = collect(&mut sandbox.command(entry, shell, script), capture);
        (result, snapshot(&sandbox.work()))
    };
    let without = run(None);
    entries_of(shell).iter().find_map(|entry| {
        let with = run(Some(*entry));
        (with != without).then(|| {
            format!(
                "{script}\n  {shell:?} {entry:?} {capture:?} same files: {}\n  with    {:?}\n  without {:?}",
                with.1 == without.1,
                with.0,
                without.0
            )
        })
    })
}

/// Acceptance criterion 2.
#[test]
fn calls_that_are_handed_over_change_nothing() {
    assert_same(
        "handed_over",
        &[
            "sed -i.bak 's/foo/bar/g' t",
            "cat t | grep foo",
            "cat t > o",
            "x=$(cat t); echo \"${#x}\"",
            "./script.sh | wc -l",
            "./fails.sh > /dev/null",
            "cat a b",
            "cat does-not-exist",
            "cat t does-not-exist a",
            "tail -c 10 t",
            "head -c 10 t",
            "tail -n +28 t | cat",
            "tail -3 t | cat",
            "tail -n +31 t",
            "tail -n +0 t",
            "head -n 0 t",
            "sed -n '40,50p' t",
            "sed -n '20,10p' t",
            "sed -n '/line 1/p' t",
            "sed '/foo/d' a",
            "sed -e 's/foo/x/' -e 's/bar/y/' a",
            "sed 's:/usr:/opt:' a",
            "sed -n '$p' t",
            "sed 's/foo",
            "cat -A crlf 2>/dev/null || cat -v crlf",
            "cat",
            "cat empty",
            "cat .",
            "cat src",
            "cat --bogus t",
            "echo stdin | cat - a",
            "echo stdin | cat",
            "cat ''",
            "cat -- -dash",
            "cat ./does/not/exist",
            "head does-not-exist",
            "tail does-not-exist",
            "tail -n 2 a b",
            "cat t | head -n 1",
            "cat <(echo from a process)",
            "sed -n '1,2p' <(cat t)",
            "cat t > /dev/null; echo $?",
        ],
    );
    #[cfg(unix)]
    assert_same(
        "handed_over_unix",
        &[
            "sed -i '' 's/foo/bar/' t 2>/dev/null; true",
            "cat t >&-",
            "cat - <&-",
            "mkfifo p; echo through a pipe > p & cat p",
            "cat /dev/null",
        ],
    );
    // Elsewhere, cat copies a file to itself until the disk is full.
    #[cfg(target_os = "linux")]
    assert_same("handed_over_self", &["cat t >> t"]);
}

/// Acceptance criterion 4: the shim is active here, and must not show.
#[test]
fn grep_within_the_budget_prints_what_the_system_prints() {
    let mut scripts = vec![
        r"grep 'foo\|bar' a",
        "grep 'foo(' a",
        "grep -E 'foo|bar' a",
        "grep -E 'foo(' a",
        "grep -F 'foo|bar' a",
        "grep -n foo a b t",
        "grep nothing a",
        "grep nothing a || echo none",
        "grep foo b",
        "grep foo crlf",
        "grep foo binary",
        "grep -a foo binary",
        "grep foo latin",
        "grep -c foo a b empty",
        "grep -l foo a b empty",
        "grep -L foo a b empty",
        "grep -o foo a",
        "grep -v foo a",
        "grep -A1 -B1 -n bar a",
        "grep -1 bar a",
        "grep -m1 foo t",
        "grep -rn foo src | sort",
        "grep -rh nothing src",
        "grep -rn bar src",
        "grep -r bar src/deep",
        "grep --include='*.rs' -rn bar .",
        "grep foo a does-not-exist t",
        "grep foo does-not-exist",
        "grep -s foo does-not-exist",
        "grep foo src",
        "grep -f patterns a",
        "grep -e foo -e bar a",
        "grep '/usr' a",
        "grep '^/usr/lib$' a",
        "grep foo ./-dash",
        "grep -- foo -dash",
        "grep foo 'with space'",
        "grep '' empty",
        "grep '[' a",
        "grep --color=auto foo a",
        "grep",
        "grep foo",
        "grep -q foo a",
        "grep -c nothing a",
        "echo foo | grep foo",
        "echo foo | grep foo -",
        "grep foo a | cat",
        "if grep foo a; then echo yes; fi",
        "x=$(grep -c foo a); echo $x",
        "grep foo <(cat a)",
    ];
    // macOS has no -P. Its grep then says so, with or without the shim.
    scripts.push(r"grep -P 'fo+\b' a");
    assert_same("grep_same", &scripts);
}

#[test]
fn grep_really_goes_through_the_shim() {
    let sandbox = Sandbox::new("grep_active");
    sandbox.write("long", "foo ".repeat(1000) + "\n");
    for shell in shells().into_iter().filter(|shell| !loses_path(shell)) {
        for capture in [Capture::TwoPipes, Capture::Merged, Capture::File] {
            for entry in entries_of(&shell) {
                let script = "grep -n foo long; grep -rh foo .";
                let result = collect(&mut sandbox.command(Some(*entry), &shell, script), capture);
                let cut = "... [truncated 3702 chars]\n";
                let count = result.stdout.matches("[truncated ").count();
                let place = format!("{shell:?} {entry:?} {capture:?}: {result:?}");
                assert!(result.stdout.contains(cut) && count == 2, "{place}");
                assert_eq!(result.code, Some(0), "{place}");
            }
        }
    }
}

#[test]
fn grep_beyond_the_budget_stops_with_the_exit_code_of_a_match() {
    let sandbox = Sandbox::new("grep_budget");
    let lines: String = (0..20_000).map(|n| format!("foo {n}\n")).collect();
    sandbox.write("many", &lines);
    for (entry, capture) in [
        (Entry::Exec, Capture::TwoPipes),
        (Entry::BashEnv, Capture::Merged),
        (Entry::Exec, Capture::File),
    ] {
        let run = |script: &str| sandbox.run(Some(entry), capture, script);
        let result = run("grep foo many");
        assert_eq!(result.code, Some(0));
        let (body, notice) = result.stdout.split_once("[ard: ").unwrap();
        assert!(lines.starts_with(body) && body.len() > 11_900 && body.len() <= 12_000);
        assert_eq!(notice.lines().count(), 1, "{notice}");
        // Lines of -c are no matches: the exit code is that of the whole run.
        let mut script = "ARD_MAX_CHARS=20 grep -c nothing".to_owned();
        script += &" many".repeat(20);
        let result = run(&script);
        assert!(result.stdout.contains("[ard: "), "{result:?}");
        assert_eq!(result.code, Some(1), "{result:?}");
        // Error messages are no matches either.
        let script = "ARD_MAX_CHARS=60 grep foo no1 no2 no3 no4 no5";
        assert_eq!(run(script).code, Some(2));
        // An invalid limit is not the business of a stand-in for grep.
        let result = run("ARD_MAX_CHARS=x grep -m1 foo many");
        assert_eq!((result.stdout.as_str(), result.code), ("foo 0\n", Some(0)));
    }
}

/// grep skips the file it writes to, which it cannot see behind a pipe.
#[cfg(unix)]
#[test]
fn grep_does_not_search_the_file_that_collects_its_output() {
    let sandbox = Sandbox::new("own_output");
    sandbox.write("a", "foo ".repeat(200) + "\n");
    for script in [
        "grep -r foo .",
        "grep foo a collected",
        "grep foo a",
        #[cfg(target_os = "linux")]
        "cat a; cat collected",
    ] {
        let run = |entry| {
            let path = sandbox.work().join("collected");
            fs::write(&path, "").unwrap();
            let file = fs::OpenOptions::new().append(true).open(&path).unwrap();
            let mut command = sandbox.command(entry, &bash(), script);
            command.stdout(file.try_clone().unwrap()).stderr(file);
            let code = command.status().unwrap().code();
            (fs::read_to_string(path).unwrap(), code)
        };
        let (with, code) = run(Some(Entry::Exec));
        let (without, expected) = run(None);
        assert_eq!(code, expected, "{script}");
        if script == "grep foo a" {
            assert!(with.contains("[truncated "), "{with}");
        } else if script.starts_with("grep") {
            assert_eq!(with, without, "{script}");
        } else {
            assert!(
                with.lines().count() <= without.lines().count() + 2,
                "{with}"
            );
        }
    }
}

/// Acceptance criterion 1.
#[test]
fn a_huge_line_is_cut_and_the_suggested_commands_give_the_rest() {
    let sandbox = Sandbox::new("huge_line");
    let line: String = (0..)
        .flat_map(|n: u32| format!("é漢🦀'\"$x\\ {n};").chars().collect::<Vec<_>>())
        .take(100_000)
        .collect();
    fs::create_dir(sandbox.work().join("it's a dir")).unwrap();
    sandbox.write("it's a dir/bundle.min.js", &line);
    // The agent's next command starts in its own directory again.
    let mut script = "cd \"it's a dir\" && cat bundle.min.js".to_owned();
    let mut read = String::new();
    for round in 0.. {
        assert!(round < 20, "no progress: {script}");
        let result = sandbox.run(Some(Entry::Exec), Capture::Merged, &script);
        assert_eq!(result.code, Some(0), "{script}: {result:?}");
        let mut lines = result.stdout.lines();
        lines.next().unwrap();
        let body = lines.next().unwrap();
        assert!(body.chars().count() < 12_000);
        let shown = body.strip_prefix("1\t").unwrap();
        read += shown
            .rsplit_once("... [truncated ")
            .map_or(shown, |(text, _)| text);
        let Some(next) = lines.next() else {
            break;
        };
        next.strip_prefix("next: ").unwrap().clone_into(&mut script);
        assert!(script.contains("--col"), "{script}");
    }
    assert!(
        read == line,
        "{} of {} characters",
        read.chars().count(),
        100_000
    );
}

#[test]
fn enhanced_calls_print_numbered_lines_of_the_range() {
    let sandbox = Sandbox::new("ranges");
    let lines: String = (1..=5000).map(|n| format!("line {n}\n")).collect();
    sandbox.write("f", &lines);
    let numbers = |result: &Captured| -> Vec<usize> {
        let lines = result
            .stdout
            .lines()
            .filter_map(|line| line.split_once("\tline "));
        lines
            .map(|(number, text)| {
                assert_eq!(number, text);
                text.parse().unwrap()
            })
            .collect()
    };
    for (script, first, last, truncated) in [
        ("sed -n '7p' f", 7, 7, false),
        ("sed -n '10,20p' f", 10, 20, false),
        ("sed -n '4990,$p' f", 4990, 5000, false),
        ("sed -n '4990,9999p' f", 4990, 5000, false),
        ("head f", 1, 10, false),
        ("head -n 3 f", 1, 3, false),
        ("head -3 f", 1, 3, false),
        ("tail f", 4991, 5000, false),
        ("tail -n 3 f", 4998, 5000, false),
        ("tail -3 f", 4998, 5000, false),
        ("tail -n +4990 f", 4990, 5000, false),
        ("tail -n +100 f", 100, 0, true),
        ("cat f", 1, 0, true),
        ("cat -n f", 1, 0, true),
        ("tail -n 4999 f", 2, 0, true),
        ("head -n 4000 f", 1, 0, true),
        ("sed -n '100,4000p' f", 100, 0, true),
    ] {
        let result = sandbox.run(Some(Entry::BashEnv), Capture::TwoPipes, script);
        assert_eq!((result.code, result.stderr.as_str()), (Some(0), ""));
        let numbers = numbers(&result);
        assert_eq!(numbers[0], first, "{script}");
        let next = result.stdout.lines().last().unwrap().strip_prefix("next: ");
        assert_eq!(next.is_some(), truncated, "{script}");
        if let Some(next) = next {
            let more = sandbox.run(Some(Entry::BashEnv), Capture::TwoPipes, next);
            let expected = format!("line {}\n", numbers.last().unwrap() + 1);
            assert!(more.stdout.contains(&expected), "{next}: {more:?}");
            let end = script.contains("4000").then_some(" -e 4000");
            assert!(next.ends_with(end.unwrap_or("")), "{next}");
        } else {
            assert_eq!(*numbers.last().unwrap(), last, "{script}");
        }
    }
    let result = sandbox.run(
        Some(Entry::Exec),
        Capture::Merged,
        "head -n 1 f && tail -n 1 f",
    );
    assert_eq!(result.stdout.matches(" of 5000\n").count(), 2);
}

#[test]
fn a_binary_file_is_refused_only_where_it_would_reach_the_agent() {
    let sandbox = Sandbox::new("binary");
    sandbox.write("x.png", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR");
    let result = sandbox.run(Some(Entry::Exec), Capture::TwoPipes, "cat x.png");
    assert_eq!((result.code, result.stdout.as_str()), (Some(2), ""));
    assert!(result.stderr.contains("binary"), "{result:?}");
    let result = sandbox.run(Some(Entry::Exec), Capture::TwoPipes, "cat x.png | wc -c");
    assert_eq!(result.stdout.trim(), "16");
}

/// Acceptance criterion 9.
#[test]
fn nothing_is_written() {
    let sandbox = Sandbox::new("stateless");
    fill(&sandbox);
    let before = snapshot(&sandbox.root);
    let script = "cat t; head t; grep -rn foo src; cat a b; ard read t; sed -n 1p t | cat";
    for entry in [Entry::Exec, Entry::BashEnv] {
        let result = sandbox.run(Some(entry), Capture::TwoPipes, script);
        assert_eq!(result.stderr, "");
        assert!(result.stdout.contains("t:1-30 of 30\n"));
    }
    assert!(snapshot(&sandbox.root) == before);
}

/// Acceptance criterion 8.
#[test]
fn the_system_command_is_found_behind_any_number_of_shims() {
    let mut sandbox = Sandbox::new("recursion");
    sandbox.write("t", "secret\n");
    let own = sandbox.shims.clone();
    // Copies of the files themselves, as if from another version.
    let copy = |name: &str| {
        let dir = sandbox.root.join(name);
        fs::create_dir(&dir).unwrap();
        for entry in fs::read_dir(&own).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), dir.join(entry.file_name())).unwrap();
        }
        dir
    };
    let (first, second) = (copy("copy1"), copy("copy2"));
    let mut directories = vec![own.clone(), first.clone(), own.clone(), second.clone()];
    #[cfg(unix)]
    {
        let link = sandbox.root.join("link");
        std::os::unix::fs::symlink(&own, &link).unwrap();
        directories.push(link);
    }
    directories.extend([first, own, second]);
    let system = std::env::var_os("PATH").unwrap();
    directories.extend(std::env::split_paths(&system));
    sandbox.path = Some(std::env::join_paths(directories).unwrap());
    for shell in shells() {
        for entry in entries_of(&shell) {
            for (script, stdout) in [
                ("cat t | cat", "secret\n"),
                ("cat t t", "secret\nsecret\n"),
                ("grep secret t", "secret\n"),
                ("grep -c secret < t", "1\n"),
                ("cat t | sed 's/s/S/' | head -n 1 | tail -n 1", "Secret\n"),
            ] {
                let mut command = sandbox.command(Some(*entry), &shell, script);
                let result = collect(&mut command, Capture::TwoPipes);
                assert_eq!(result.stdout, stdout, "{shell:?} {script}: {result:?}");
                assert_eq!(result.stderr, "", "{shell:?} {script}");
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn without_a_system_command_the_shim_fails_like_a_shell() {
    let mut sandbox = Sandbox::new("missing");
    let copy = sandbox.root.join("copy");
    fs::create_dir(&copy).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_ard"), copy.join("cat")).unwrap();
    sandbox.path = Some(std::env::join_paths([&copy, &sandbox.shims]).unwrap());
    let result = sandbox.run(Some(Entry::Exec), Capture::TwoPipes, "cat t u");
    assert_eq!((result.code, result.stdout.as_str()), (Some(127), ""));
    assert!(result.stderr.contains("'cat' was not found"), "{result:?}");
}

/// sed can run commands. They inherit the environment of the sed that the shim
/// started, but not its place on PATH.
#[cfg(target_os = "linux")]
#[test]
fn a_shim_below_a_system_command_starts_its_own_search() {
    let sandbox = Sandbox::new("below");
    sandbox.write("t", "secret\n");
    let script = "sed '1e sed s/secret/inner/ t; cat t t' t";
    let result = sandbox.run(Some(Entry::Exec), Capture::TwoPipes, script);
    assert_eq!(
        result.stdout, "inner\nsecret\nsecret\nsecret\n",
        "{result:?}"
    );
}

#[cfg(unix)]
#[test]
fn signals_reach_the_system_command_as_without_a_shim() {
    use std::os::unix::process::CommandExt;
    let sandbox = Sandbox::new("signals");
    // Ends silently on a closed pipe, by the signal.
    let script = "set -o pipefail; cat /dev/zero | head -c 1 | wc -c; echo $?";
    for entry in [None, Some(Entry::Exec), Some(Entry::BashEnv)] {
        for ignored in [false, true] {
            let mut command = sandbox.command(entry, &bash(), script);
            // SAFETY: signal may be called between fork and exec.
            unsafe {
                command.pre_exec(move || {
                    let action = if ignored {
                        libc::SIG_IGN
                    } else {
                        libc::SIG_DFL
                    };
                    libc::signal(libc::SIGPIPE, action);
                    Ok(())
                });
            }
            let result = collect(&mut command, Capture::TwoPipes);
            // If the caller ignores the signal, cat reports a failed write.
            let code = if ignored { "1" } else { "141" };
            assert!(
                result.stdout.trim().ends_with(code),
                "{entry:?} {ignored} {result:?}"
            );
            assert_eq!(!result.stderr.is_empty(), ignored, "{entry:?} {result:?}");
        }
    }
    // A signal to the process that the shell knows reaches the command itself.
    sandbox.write("log", "x\n");
    let script = "tail -f log > /dev/null & sleep 0.5; kill -TERM $!; wait $!; echo $?";
    let result = sandbox.run(Some(Entry::Exec), Capture::TwoPipes, script);
    assert_eq!(result.stdout, "143\n", "{result:?}");
}

/// The file behind BASH_ENV runs inside every bash script.
#[test]
fn bash_env_leaves_no_trace_in_the_shell() {
    let mut sandbox = Sandbox::new("bash_env");
    sandbox.write("t", "x\n");
    let scripts = [
        "echo $? $# \"$0\" $- $SHLVL; set -o | grep -v history | sort; shopt | sort",
        "set -u; echo ok; compgen -v | grep -i ard_ | grep -v ^ARD_; echo end",
        "echo out; echo err >&2; (exit 3)",
        "ls /dev/fd/8 /dev/fd/9 2>/dev/null; echo none",
    ];
    for options in ["-c", "-ec", "-uc", "-xc", "-euxc", "-lc"] {
        let shell = Shell { options, ..bash() };
        for script in scripts {
            let run = |entry| {
                let mut command = sandbox.command(entry, &shell, script);
                let mut result = collect(&mut command, Capture::TwoPipes);
                // The parts of a pipeline are traced in any order.
                let mut trace: Vec<_> = result.stderr.lines().collect();
                trace.sort_unstable();
                result.stderr = trace.join("\n");
                result
            };
            assert_eq!(run(Some(Entry::BashEnv)), run(None), "{options} {script}");
        }
    }
    // Not even without the program.
    fs::rename(
        sandbox.shims.join(program("ard")),
        sandbox.root.join("moved"),
    )
    .unwrap();
    let mut command = sandbox.command(None, &bash(), "echo ok; [ -z \"$ARD_STDOUT_ID\" ]; echo $?");
    command.env("BASH_ENV", slashes(&sandbox.shims.join("bash_env.sh")));
    command.env("ARD_SHIM_DIR", slashes(&sandbox.shims));
    command.env("ARD_BIN", slashes(&sandbox.shims.join(program("ard"))));
    assert_eq!(collect(&mut command, Capture::TwoPipes).stdout, "ok\n0\n");
    fs::rename(
        sandbox.root.join("moved"),
        sandbox.shims.join(program("ard")),
    )
    .unwrap();

    // The one that the user had still runs, first, and bash expands its name.
    sandbox.write(
        "mine.sh",
        "MINE=\"${MINE:-}yes\"; PATH=/mine:$PATH; set -f; echo mine >&2\n",
    );
    let value = "$HOME/mine.sh";
    sandbox.variables.push(("BASH_ENV", value.into()));
    let script = "echo $MINE; case $- in *f*) echo kept;; esac; cat t; case $PATH in *\"shims:/mine:\"*) echo path;; esac";
    for entry in [Entry::Exec, Entry::BashEnv] {
        let result = sandbox.run(Some(entry), Capture::TwoPipes, script);
        assert!(result.stdout.starts_with("yes\nkept\nt:1"), "{result:?}");
        assert!(result.stdout.ends_with("\npath\n"), "{result:?}");
        assert_eq!(result.stderr, "mine\n");
    }
    // Activating twice must not make the file load itself.
    let first = sandbox.shims.join("bash_env.sh");
    let mut command = ard(&["env"]);
    command
        .arg(&sandbox.shims)
        .env("BASH_ENV", first)
        .env("ARD_SHIM_DIR", &sandbox.shims);
    let output = command.output().unwrap();
    assert!(!text(&output.stdout).contains("ARD_NEXT_BASH_ENV"));
}

fn program(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

fn slashes(path: &Path) -> String {
    path.to_str().unwrap().replace('\\', "/")
}

#[test]
fn env_prints_commands_that_a_shell_can_evaluate() {
    let sandbox = Sandbox::new("env_eval");
    sandbox.write("t", "x\n");
    let ard = slashes(Path::new(env!("CARGO_BIN_EXE_ard")));
    let shims = slashes(&sandbox.shims);
    let script = format!(
        "eval \"$('{ard}' env \"{shims}\")\"; eval \"$(ard env \"$ARD_SHIM_DIR\")\"; \
         '{}' -c 'cat t'; '{}' -c 'cat t | cat'",
        slashes(&bash().program),
        slashes(&bash().program),
    );
    for shell in shells() {
        let result = collect(
            &mut sandbox.command(None, &shell, &script),
            Capture::TwoPipes,
        );
        assert_eq!(result.stderr, "", "{shell:?}");
        let expected = format!("{ENHANCED}1\tx\nx\n");
        assert_eq!(result.stdout, expected, "{shell:?}");
    }
}

#[test]
fn exec_passes_arguments_and_exit_codes_on() {
    let sandbox = Sandbox::new("exec");
    let mut command = ard(&["exec", "--shims"]);
    command.arg(&sandbox.shims).arg("--").arg(bash().program);
    command.args([
        "-c",
        "printf '[%s]' \"$@\"; exit 42",
        "x",
        "a b",
        "",
        "--json",
        "é\"'\\",
        "*",
        "a\\\"b",
        "two\nlines",
        "c d\\",
    ]);
    let output = command.output().unwrap();
    assert_eq!(
        text(&output.stdout),
        "[a b][][--json][é\"'\\][*][a\\\"b][two\nlines][c d\\]"
    );
    assert_eq!(output.status.code(), Some(42));

    let run = |args: &[&str]| {
        let mut command = ard(&["exec", "--shims"]);
        command
            .arg(&sandbox.shims)
            .args(args)
            .current_dir(sandbox.work());
        command.output().unwrap()
    };
    let output = run(&["--", "no-such-command"]);
    assert_eq!(output.status.code(), Some(127));
    assert!(text(&output.stderr).contains("no-such-command"));
    assert_eq!(run(&["--"]).status.code(), Some(2));
    #[cfg(unix)]
    {
        sandbox.write("not-executable", "");
        let output = run(&["--", "./not-executable"]);
        assert_eq!(output.status.code(), Some(126), "{output:?}");
    }
    // Limits given as options reach the shims.
    sandbox.write("t", "0123456789\n");
    let mut command = ard(&["exec", "--max-line-len", "3", "--shims"]);
    command.arg(&sandbox.shims).arg("--").arg(bash().program);
    command.args(["-c", "cat t"]).current_dir(sandbox.work());
    let output = command.output().unwrap();
    assert!(text(&output.stdout).contains("012... [truncated 7 chars]"));

    // An invalid limit must not stop every command.
    let mut command = sandbox.command(Some(Entry::Exec), &bash(), "echo ok");
    command.env("ARD_MAX_CHARS", "x");
    assert_eq!(collect(&mut command, Capture::TwoPipes).stdout, "ok\n");
}

#[test]
fn exec_finds_the_shims_in_the_documented_order() {
    let sandbox = Sandbox::new("exec_order");
    let home = sandbox.root.join("home");
    let run = |variable: Option<&Path>| {
        let mut command = ard(&["exec", "--"]);
        command
            .arg(bash().program)
            .args(["-c", "echo \"$ARD_SHIM_DIR\""]);
        command.env("HOME", &home).env("USERPROFILE", &home);
        if let Some(dir) = variable {
            command.env("ARD_SHIM_DIR", dir);
        }
        command.output().unwrap()
    };
    let output = run(None);
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("ard shims"), "{output:?}");
    assert!(!home.exists());

    let default = home.join(".ard").join("shims");
    assert!(
        ard(&["shims"])
            .arg(&default)
            .output()
            .unwrap()
            .status
            .success()
    );
    let shown = |output: &std::process::Output| text(&output.stdout).trim().to_owned();
    assert_eq!(shown(&run(None)), slashes(&default));
    assert_eq!(shown(&run(Some(&sandbox.shims))), slashes(&sandbox.shims));
}

#[test]
fn shims_never_replaces_what_ard_did_not_create() {
    let root = directory("install");
    let dir = root.join("bin");
    fs::create_dir(&dir).unwrap();
    let install = |args: &[&str]| {
        ard(&[&["shims"], args].concat())
            .arg(&dir)
            .output()
            .unwrap()
    };
    let cat = if cfg!(windows) { "cat.exe" } else { "cat" };
    for (name, content) in [
        (cat, &b"#!/bin/sh\necho mine\n"[..]),
        (cat, b""),
        ("bash_env.sh", b"echo mine\n"),
        (
            "bash_env.sh",
            b"# notes\n# more\n# Created by 'ard shims'.\n",
        ),
    ] {
        fs::write(dir.join(name), content).unwrap();
        fs::write(dir.join("other"), "x").unwrap();
        let before = snapshot(&root);
        for args in [&["--json"][..], &["--check", "--json"]] {
            let json = json_error(&install(args), "io");
            let message = json["error"]["message"].as_str().unwrap();
            assert!(message.contains(name), "{message}");
        }
        assert!(snapshot(&root) == before, "{name}");
        fs::remove_file(dir.join(name)).unwrap();
    }
    fs::create_dir(dir.join(cat)).unwrap();
    assert_eq!(install(&[]).status.code(), Some(2));
    fs::remove_dir(dir.join(cat)).unwrap();
    #[cfg(unix)]
    for target in ["/bin/cat", "no-such-target", ".", "other"] {
        std::os::unix::fs::symlink(target, dir.join("cat")).unwrap();
        assert_eq!(install(&[]).status.code(), Some(2), "{target}");
        assert_eq!(fs::read_link(dir.join("cat")).unwrap(), Path::new(target));
        fs::remove_file(dir.join("cat")).unwrap();
    }
    assert_eq!(snapshot(&root).len(), 2, "only the directory and `other`");
}

#[test]
fn shims_can_be_created_again_and_checked() {
    let root = directory("reinstall");
    let dir = root.join("new/shims");
    let run = |args: &[&str]| {
        ard(&[&["shims"], args].concat())
            .arg(&dir)
            .output()
            .unwrap()
    };
    assert_eq!(run(&["--check"]).status.code(), Some(2));
    assert!(!root.join("new").exists(), "--check writes nothing");
    assert!(run(&[]).status.success());
    let first = snapshot(&root);
    let expected = if cfg!(windows) { 12 } else { 7 };
    assert_eq!(fs::read_dir(&dir).unwrap().count(), expected);
    assert!(run(&[]).status.success());
    assert!(snapshot(&root) == first);
    assert!(run(&["--check"]).status.success());

    // An older script, and a program that is another file of this version.
    let script = dir.join("bash_env.sh");
    fs::write(&script, "# Created by 'ard shims'. Older.\n").unwrap();
    let json = json_error(&run(&["--check", "--json"]), "io");
    assert!(
        json["error"]["message"]
            .as_str()
            .unwrap()
            .contains("bash_env.sh")
    );
    assert!(run(&[]).status.success());
    assert!(run(&["--check"]).status.success());
    #[cfg(unix)]
    {
        // Left behind by an ard that was removed.
        fs::remove_file(dir.join("cat")).unwrap();
        std::os::unix::fs::symlink("/no/longer/there/ard", dir.join("cat")).unwrap();
        assert_eq!(run(&["--check"]).status.code(), Some(2));
        assert!(run(&[]).status.success());
        assert!(snapshot(&root) == first);
        // Called by a link, as from a package manager, the shims use the link.
        let link = root.join("ard");
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_ard"), &link).unwrap();
        let other = root.join("other");
        let mut command = std::process::Command::new(&link);
        assert!(command.arg("shims").arg(&other).status().unwrap().success());
        assert_eq!(fs::read_link(other.join("cat")).unwrap(), link);
        // Called by the shims themselves, they must not point to themselves.
        let mut command = std::process::Command::new(other.join("ard"));
        command.arg("shims").arg(&other).current_dir(&root);
        fs::remove_file(other.join("cat")).unwrap();
        assert!(command.status().unwrap().success());
        assert_ne!(fs::read_link(other.join("cat")).unwrap(), other.join("ard"));
        assert!(other.join("cat").exists());
        // PATH cannot hold a directory with a colon.
        let output = ard(&["shims"]).arg(root.join("a:b")).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(!root.join("a:b").exists());
    }
}

/// Programs outside Git Bash start the `.exe` files.
#[cfg(windows)]
#[test]
fn native_programs_use_the_shims_too() {
    use std::io::Read;
    use std::process::Command;

    let mut sandbox = Sandbox::new("native");
    fill(&sandbox);
    sandbox.write("one", "secret\n");
    sandbox.write("long", "foo ".repeat(1000) + "\n");
    // The system commands, as a developer may have them on PATH.
    let tools = shells().pop().unwrap().program;
    let system = std::env::var_os("PATH").unwrap();
    let directories = [tools.parent().unwrap().to_path_buf()].into_iter();
    let path = std::env::join_paths(directories.chain(std::env::split_paths(&system)));
    sandbox.path = Some(path.unwrap());
    let cmd = Shell {
        program: "cmd.exe".into(),
        options: "/c",
    };
    let run =
        |entry, capture, script: &str| collect(&mut sandbox.command(entry, &cmd, script), capture);
    for capture in [Capture::Merged, Capture::TwoPipes, Capture::File] {
        for script in [
            "cat one | cat",
            "cat t a",
            "cat nope",
            "cat one > o && type o",
            "sed s/foo/bar/ a",
            "sed /foo/d a",
            "grep foo a b",
            "grep nothing a",
            "grep foo nope a",
            "grep -c foo a | cat",
            "grep fo*( a",
            "tail -c 5 t",
        ] {
            let with = run(Some(Entry::Exec), capture, script);
            assert_eq!(with, run(None, capture, script), "{capture:?} {script}");
        }
        let result = run(Some(Entry::Exec), capture, "cat one");
        assert!(result.stdout.starts_with("one:1 of 1\n"), "{result:?}");
        let result = run(Some(Entry::Exec), capture, "grep foo long");
        assert!(
            result.stdout.contains("[truncated 3700 chars]"),
            "{result:?}"
        );
    }

    // Ending the shim ends the command: its output closes.
    let mut tail = Command::new(sandbox.shims.join("tail.exe"))
        .args(["-f", "one"])
        .current_dir(sandbox.work())
        .env("PATH", sandbox.path.as_ref().unwrap())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut output = tail.stdout.take().unwrap();
    let mut start = [0; 7];
    output.read_exact(&mut start).unwrap();
    assert_eq!(&start, b"secret\n");
    tail.kill().unwrap();
    assert_eq!(output.read(&mut start).unwrap(), 0);
    tail.wait().unwrap();
}

/// Git Bash rewrites arguments that look like its own paths, but not these.
#[test]
fn places_with_absolute_paths_work_in_every_shell() {
    let sandbox = Sandbox::new("places");
    fill(&sandbox);
    for script in [
        "ard read \"$PWD/t:2-3,30\" a:1",
        "ard \"$PWD/t:2-3,30-\" \"$PWD/a:1-1\"",
    ] {
        let result = sandbox.run(Some(Entry::Exec), Capture::Merged, script);
        assert_eq!(result.code, Some(0), "{result:?}");
        let lines: Vec<&str> = result.stdout.lines().collect();
        assert!(lines[0].ends_with(" | 2 ranges of 30 lines"), "{result:?}");
        let expected = ["2\tline 2 foo", "3\tline 3 foo", "--", "30\tline 30 foo"];
        assert_eq!(lines[1..5], expected);
        assert_eq!(lines[6], "1\tfoo");
    }
}

/// Git Bash also takes some of these for lists of paths.
#[test]
fn old_versions_of_files_can_be_named_in_every_shell() {
    let sandbox = Sandbox::new("versions");
    fill(&sandbox);
    let git = |args: &[&str]| {
        let settings = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
        let mut command = std::process::Command::new("git");
        command
            .args(settings)
            .args(args)
            .current_dir(sandbox.work());
        assert!(command.status().unwrap().success(), "{args:?}");
    };
    fs::create_dir(sandbox.work().join(".github")).unwrap();
    fs::write(sandbox.work().join(".github/x.yml"), "x\n").unwrap();
    git(&["init", "--quiet"]);
    git(&["add", "--all"]);
    git(&["commit", "--quiet", "--message=one"]);
    git(&["branch", "origin/topic"]);
    for version in [
        "HEAD:a",
        "HEAD^:a",
        "HEAD~0:.github/x.yml",
        "origin/topic:a",
        "origin/topic:./a",
        "origin/topic:.github/x.yml",
        "origin/topic:.github/x.yml:1",
    ] {
        let script = format!("ard read '{version}'");
        let result = sandbox.run(Some(Entry::Exec), Capture::Merged, &script);
        if version == "HEAD^:a" {
            let expected = "'HEAD^' is no revision of git";
            assert!(result.stdout.contains(expected), "{result:?}");
            continue;
        }
        assert_eq!(result.code, Some(0), "{version}: {result:?}");
        assert!(result.stdout.starts_with(version), "{result:?}");
        let script = format!("ard blame '{version}'");
        let result = sandbox.run(Some(Entry::Exec), Capture::Merged, &script);
        assert!(result.stdout.starts_with(version), "{result:?}");
    }
}
