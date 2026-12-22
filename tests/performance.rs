//! Timing, run on its own: `cargo test --release --test performance -- --ignored --nocapture`

mod common;

use std::process::Stdio;
use std::time::{Duration, Instant};

use common::{ard, directory};

/// 95th percentile of 100 runs of the whole process, with the file in cache.
fn p95(dir: &std::path::Path, args: &[&str]) -> Duration {
    let mut times: Vec<Duration> = (0..100)
        .map(|_| {
            let mut command = ard(args);
            command.current_dir(dir).stdout(Stdio::null());
            let start = Instant::now();
            assert!(command.status().unwrap().success());
            start.elapsed()
        })
        .collect();
    times.sort();
    times[94]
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
