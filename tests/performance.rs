//! Timing, run on its own: `cargo test --release --test performance -- --ignored --nocapture`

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
        assert!(command.status().unwrap().success());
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
fn an_outline_of_5000_lines_takes_less_than_30_ms_but_60_for_c() {
    let dir = directory("performance_outline");
    let samples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/samples");
    let mut slow = Vec::new();
    for name in [
        "rs", "py", "ts", "tsx", "jsx", "go", "c", "cpp", "java", "cs", "rb",
    ] {
        let file = format!("sample.{name}");
        let source = std::fs::read_to_string(samples.join(&file)).unwrap();
        // Ruby stops reading at this mark.
        let lines = source.lines().take_while(|line| *line != "__END__");
        let lines: Vec<&str> = lines.collect();
        let lines: Vec<&str> = lines.iter().copied().cycle().take(5000).collect();
        std::fs::write(dir.join(&file), lines.join("\n")).unwrap();
        // Building the syntax tree alone takes about 25 ms for these two.
        let is_c = ["c", "cpp"].contains(&name);
        let limit = Duration::from_millis(if is_c { 60 } else { 30 });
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
