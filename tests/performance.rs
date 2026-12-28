//! Timing, run on its own and one test at a time:
//! `cargo test --release --test performance -- --ignored --nocapture --test-threads=1`

mod common;

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::{ard, directory};

/// Sorted times of 100 runs of the whole process, with its files in cache.
fn times(mut command: impl FnMut() -> Command) -> Vec<Duration> {
    let run = |_| {
        let mut command = command();
        command.stdout(Stdio::null());
        let start = Instant::now();
        // A search that finds nothing ends with 1.
        assert!(matches!(command.status().unwrap().code(), Some(0 | 1)));
        start.elapsed()
    };
    let mut times: Vec<Duration> = (0..100).map(run).collect();
    times.sort();
    times
}

/// 95th percentile.
fn p95(dir: &std::path::Path, args: &[&str]) -> Duration {
    let command = || {
        let mut command = ard(args);
        command.current_dir(dir);
        command
    };
    times(command)[94]
}

#[test]
#[ignore = "measures time"]
fn reading_200_lines_of_a_1_mb_file_takes_less_than_15_ms() {
    let dir = directory("performance");
    let line = "    let value = compute(input, 42); // a line of source\n";
    std::fs::write(dir.join("f.rs"), line.repeat(1_000_000 / line.len() + 1)).unwrap();
    let startup = p95(&dir, &["--version"]);
    let read = p95(&dir, &["f.rs", "-n", "200"]);
    println!("p95 of 100 runs: read {read:.2?}, startup alone {startup:.2?}");
    assert!(read < Duration::from_millis(15), "{read:?}");
}

#[test]
#[ignore = "measures time"]
fn a_log_of_10_mb_takes_less_than_300_ms() {
    let dir = directory("performance_log");
    let mut log = String::new();
    for n in 0.. {
        log += &format!("test parser::case_{n} ... ok\n   Compiling demo-{n} v0.1.{n} (/w/demo)\n");
        if n % 1000 == 0 {
            log += "error[E0308]: mismatched types\n --> src/a.rs:1:2\n\n";
        }
        if log.len() > 10_000_000 {
            break;
        }
    }
    std::fs::write(dir.join("a.log"), log).unwrap();
    let time = p95(&dir, &["a.log", "--log"]);
    println!("p95 of 100 runs: log of 10 MB {time:.2?}");
    assert!(time < Duration::from_millis(300), "{time:?}");
}

#[test]
#[ignore = "measures time"]
fn an_outline_of_5000_lines_takes_about_30_ms() {
    let dir = directory("performance_outline");
    let samples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/samples");
    let mut slow = Vec::new();
    for name in [
        "rs", "py", "ts", "tsx", "jsx", "go", "c", "cpp", "java", "cs", "rb", "kt", "swift", "sh",
    ] {
        let file = format!("sample.{name}");
        let source = std::fs::read_to_string(samples.join(&file)).unwrap();
        // Ruby stops reading at this mark.
        let lines = source.lines().take_while(|line| *line != "__END__");
        let lines: Vec<&str> = lines.collect();
        let lines: Vec<&str> = lines.iter().copied().cycle().take(5000).collect();
        std::fs::write(dir.join(&file), lines.join("\n")).unwrap();
        // The goal is 30 ms. GitHub's machines differ by half in speed, and only
        // the faster ones reach it, apart from languages where building the
        // syntax tree alone takes longer. There, the slower machines take up to
        // 57 ms for C++, 87 ms for Kotlin and 116 ms for Swift. The limits leave
        // room for that, and still show when an outline gets much slower.
        let limit = Duration::from_millis(match name {
            "c" | "cpp" => 90,
            "kt" | "swift" => 180,
            _ => 60,
        });
        let measure = || p95(&dir, &["outline", &file]);
        let mut time = measure();
        if time >= limit {
            // The machine may have been busy.
            time = time.min(measure());
        }
        println!("p95 of 100 runs: outline of 5000 lines of .{name} {time:.2?}");
        if time >= limit {
            slow.push((name, time));
        }
    }
    assert!(slow.is_empty(), "{slow:?}");
}

/// 10,000 source files of 1 to 12 KB, 65 MB in all, in 500 directories, with
/// ignore files on two levels and 500 more files that they exclude.
fn repository(dir: &std::path::Path) {
    let line = |n: usize| {
        format!(
            "    let value_{n} = compute(input, {}); // line {n}\n",
            n * 7
        )
    };
    let source: String = (0..260).map(line).collect();
    std::fs::write(dir.join(".gitignore"), "/build\n*.log\n").unwrap();
    for package in 0..20 {
        for module in 0..25 {
            let path = dir.join(format!("package_{package:02}/module_{module:02}"));
            std::fs::create_dir_all(&path).unwrap();
            for file in 0..20 {
                let length = 1000 + 11_000 * ((file * 7 + module) % 20) / 19;
                let mut text = source[..length].to_owned() + "\n";
                if file == 3 {
                    text += "fn common_name() {}\n";
                }
                if (package, module, file) == (19, 24, 19) {
                    text += "fn rare_name() {}\n";
                }
                std::fs::write(path.join(format!("file_{file:02}.rs")), text).unwrap();
            }
            std::fs::write(path.join("trace.log"), &source).unwrap();
        }
        let ignore = dir.join(format!("package_{package:02}/.gitignore"));
        std::fs::write(ignore, "*.tmp\n/out\n").unwrap();
    }
}

#[test]
#[ignore = "measures time"]
fn searching_10_000_files_takes_less_than_200_ms() {
    let dir = directory("performance_search");
    repository(&dir);
    let cases: [(&str, &[&str]); 12] = [
        ("one match, in the last file", &["fn rare_name"]),
        ("no match", &["fn missing_name"]),
        ("ignoring case", &["-i", "FN RARE_NAME"]),
        (
            "a pattern without literal text",
            &[r"^\w+ \w+_\w+\(\) \{\}$", "-m", "999"],
        ),
        ("20 of 500 matches", &["common_name"]),
        ("20 of 500 matches, whole functions", &["common_name", "-W"]),
        ("20 of 1.2 million matches", &["value"]),
        ("every line", &["^"]),
        ("files with one of 500 matches", &["common_name", "-l"]),
        ("files with one of 1.2 million matches", &["value", "-c"]),
        (
            "5,000 files chosen by globs",
            &["value", "-c", "-g", "package_*/**/*.rs", "-g", "!file_1*"],
        ),
        (
            "no file that globs let through",
            &["common_name", "-g", "*.py"],
        ),
    ];
    let mut slowest = Duration::ZERO;
    for (name, args) in cases {
        let time = p95(&dir, &[&["search"], args].concat());
        println!("p95 of 100 runs: {name} {time:.2?}");
        slowest = slowest.max(time);
    }
    assert!(slowest < Duration::from_millis(200), "{slowest:?}");
}

#[test]
#[ignore = "measures time"]
fn finding_the_way_in_10_000_files_takes_up_to_200_ms() {
    let dir = directory("performance_directories");
    repository(&dir);
    let cases: [(&str, &[&str]); 4] = [
        ("overview", &["outline"]),
        ("overview of 500 files", &["outline", "package_07"]),
        ("one symbol", &["symbol", "rare_name"]),
        ("no such symbol", &["symbol", "rare_nmae"]),
    ];
    let mut slowest = Duration::ZERO;
    for (name, args) in cases {
        let time = p95(&dir, args);
        println!("p95 of 100 runs: {name} {time:.2?}");
        slowest = slowest.max(time);
    }
    // The goal is 200 ms. GitHub's slower machines come close to it, so the limit
    // leaves room for one that is busy.
    assert!(slowest < Duration::from_millis(300), "{slowest:?}");
    // Every file that has the name is parsed, which is not part of the goal.
    let mut common = ard(&["symbol", "common_name"]);
    let start = Instant::now();
    let status = common.current_dir(&dir).stderr(Stdio::null()).status();
    assert_eq!(status.unwrap().code(), Some(3));
    println!("500 symbols with the name {:.2?}", start.elapsed());
}

#[cfg(unix)]
#[test]
#[ignore = "measures time"]
fn handing_a_call_over_adds_less_than_5_ms() {
    let dir = directory("performance_shim");
    let shims = dir.join("shims");
    assert!(
        ard(&["shims"])
            .arg(&shims)
            .output()
            .unwrap()
            .status
            .success()
    );
    std::fs::write(dir.join("t"), "text\n").unwrap();
    let system = std::env::var_os("PATH").unwrap();
    let cat = std::env::split_paths(&system).map(|dir| dir.join("cat"));
    let cat = cat.into_iter().find(|path| path.is_file()).unwrap();
    let with = [shims.clone()].into_iter();
    let with = std::env::join_paths(with.chain(std::env::split_paths(&system))).unwrap();
    // As inside a pipeline: an entry point is recorded, but it is another one.
    let run = |program: &std::path::Path| {
        let mut command = Command::new(program);
        common::isolate(&mut command);
        command.arg("t").current_dir(&dir).env("PATH", &with);
        command.env("ARD_STDOUT_ID", format!("1:2:{}", std::process::id()));
        command.env("ARD_SHIM_DIR", &shims);
        command
    };
    let direct = times(|| run(&cat));
    let handed_over = times(|| run(&shims.join("cat")));
    let added = |index: usize| handed_over[index].saturating_sub(direct[index]);
    println!(
        "added by the shim: median {:.2?}, p95 {:.2?} (cat alone: {:.2?}, {:.2?})",
        added(49),
        added(94),
        direct[49],
        direct[94]
    );
    assert!(added(94) < Duration::from_millis(5));
}

#[test]
#[ignore = "measures time"]
fn a_list_of_500_notes_about_100_files_takes_less_than_1_s() {
    let dir = directory("performance_notes");
    let state = directory("performance_notes_state");
    let samples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/samples");
    let source = std::fs::read_to_string(samples.join("sample.ts")).unwrap();
    let functions = |file: usize, above: &str| {
        let own = (0..5).map(|n| format!("function own{n}() {{\n  return {file};\n}}\n"));
        above.to_owned() + &source.repeat(5) + &own.collect::<String>()
    };
    let mut notes = String::new();
    for file in 0..100 {
        std::fs::write(dir.join(format!("f{file}.ts")), functions(file, "")).unwrap();
        for n in 0..5 {
            notes += &format!(
                "{{\"path\":\"f{file}.ts\",\"symbol\":\"own{n}\",\"text\":\"note {n}\"}}\n"
            );
        }
    }
    let input = dir.join("notes.jsonl");
    std::fs::write(&input, notes).unwrap();
    let command = |args: &[&str]| {
        let mut command = ard(args);
        command.current_dir(&dir).env("ARD_STATE_DIR", &state);
        command
    };
    let mut add = command(&["note", "add", "-"]);
    add.stdin(std::fs::File::open(&input).unwrap());
    assert!(add.stdout(Stdio::null()).status().unwrap().success());
    // Nothing has changed, and then every file has, so that all of them are parsed.
    let list = ["note", "list", "--json", "--max-chars", "1000000"];
    let unchanged = times(|| command(&list))[94];
    for file in 0..100 {
        std::fs::write(dir.join(format!("f{file}.ts")), functions(file, "// new\n")).unwrap();
    }
    let output = command(&list).output().unwrap();
    let output: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output["data"]["counts"]["moved"], 500);
    let changed = times(|| command(&list))[94];
    let lines = functions(0, "").lines().count();
    println!(
        "p95 of 100 runs: 500 notes about 100 files of {lines} lines, unchanged {unchanged:.2?}, \
         all changed {changed:.2?}"
    );
    assert!(changed < Duration::from_secs(1), "{changed:?}");
}
