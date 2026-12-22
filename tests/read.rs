//! `ard read` end to end: output, continuation, encodings and refusals.

mod common;

use std::fs;
use std::path::Path;
use std::process::Output;

use common::{ard, directory, json_error, text};
use serde_json::{Value, json};

fn run(dir: &Path, args: &[&str]) -> Output {
    ard(args).current_dir(dir).output().unwrap()
}

/// Runs a call that must succeed and returns its standard output.
fn stdout(dir: &Path, args: &[&str]) -> String {
    let output = run(dir, args);
    assert_eq!(text(&output.stderr), "", "{args:?}");
    assert_eq!(output.status.code(), Some(0), "{args:?}");
    text(&output.stdout).to_owned()
}

fn read_json(dir: &Path, args: &[&str]) -> Value {
    let output = stdout(dir, &[&["--json"], args].concat());
    serde_json::from_str(&output).unwrap()
}

/// The text of the lines, without their line breaks.
fn lines_of(json: &Value) -> Vec<&str> {
    let lines = json["data"]["lines"].as_array().unwrap();
    lines.iter().map(|l| l["text"].as_str().unwrap()).collect()
}

fn numbered(count: usize) -> String {
    (1..=count).map(|n| format!("line {n}\n")).collect()
}

/// A line of 100,000 characters, 1 to 4 bytes each, without a period.
fn long_line() -> String {
    let mut line = String::new();
    for n in 0.. {
        line += &format!("a{n}é漢🦀\t'\"\\$ ");
        if line.chars().count() >= 100_000 {
            break;
        }
    }
    line.chars().take(100_000).collect()
}

#[test]
fn text_output_has_a_header_numbered_lines_and_the_next_command() {
    let dir = directory("text_output");
    fs::write(dir.join("a.rs"), numbered(500)).unwrap();
    assert_eq!(
        stdout(&dir, &["read", "a.rs", "-s", "9", "-e", "11"]),
        "a.rs | lines 9-11 of 500 | 489 remaining | utf-8 | not truncated\n   \
         9 | line 9\n  \
         10 | line 10\n  \
         11 | line 11\n"
    );
    assert_eq!(
        stdout(&dir, &["read", "a.rs", "-s", "9", "--max-chars", "32"]),
        "a.rs | lines 9-10 of 500 | 490 remaining | utf-8 | truncated\n   \
         9 | line 9\n  \
         10 | line 10\n\
         next: ard read a.rs -s 11 --max-chars 32\n\
         outline: ard outline a.rs\n"
    );
}

#[test]
fn json_output_has_the_documented_fields() {
    let dir = directory("json_output");
    fs::write(dir.join("a b.rs"), "one\n\"two\" 漢\nthree\n").unwrap();
    let mut command = ard(&["read", "a b.rs", "--json", "--max-line-len", "5"]);
    let output = command
        .current_dir(&dir)
        .env("ARD_MAX_CHARS", "48")
        .output()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        json!({
            "schema": 1,
            "ok": true,
            "command": "read",
            "data": {
                "path": "a b.rs",
                "encoding": "utf-8",
                "encoding_guessed": false,
                "replacements": 0,
                "start": 1,
                "end": 2,
                "col": 1,
                "total_lines": 3,
                "remaining_lines": 1,
                "lines": [
                    { "n": 1, "text": "one", "truncated_chars": 0 },
                    { "n": 2, "text": "\"two\"", "truncated_chars": 2 },
                ],
            },
            "truncated": true,
            // A limit from the environment still applies without being named.
            "next": ["ard", "read", "a b.rs", "-s", "3", "--max-line-len", "5"],
            "error": null,
        })
    );
}

#[test]
fn text_and_json_stop_at_the_same_place() {
    let dir = directory("same_place");
    fs::write(dir.join("f"), numbered(300) + &long_line()).unwrap();
    for max_chars in ["1", "45", "100", "999", "3000"] {
        for args in [["-s", "1"], ["-s", "95"], ["-s", "301"]] {
            let args = [&["f", "--max-chars", max_chars], &args[..]].concat();
            let json = read_json(&dir, &args);
            let text = stdout(&dir, &args);
            let body = text.lines().skip(1).filter(|line| !line.contains(": "));
            let shown = json["data"]["lines"].as_array().unwrap().len();
            assert_eq!(body.count(), shown, "{args:?}");
            let next: Vec<&str> = json["next"]
                .as_array()
                .unwrap()
                .iter()
                .map(|arg| arg.as_str().unwrap())
                .collect();
            let next = format!("\nnext: {}\n", next.join(" "));
            assert!(text.contains(&next), "{text}{next}");
        }
    }
}

#[test]
fn ranges_clamp_to_the_file_and_keep_their_end_when_continued() {
    let dir = directory("ranges");
    fs::write(dir.join("f"), numbered(50)).unwrap();
    let cases: [(&[&str], [usize; 3]); 6] = [
        (&[], [1, 50, 0]),
        (&["-n", "5"], [1, 5, 45]),
        (&["-s", "10", "-n", "1"], [10, 10, 40]),
        (&["-e", "3"], [1, 3, 47]),
        (&["-s", "48", "-e", "900"], [48, 50, 0]),
        (&["-s", "50", "-n", "18446744073709551615"], [50, 50, 0]),
    ];
    for (args, [start, end, remaining]) in cases {
        let json = read_json(&dir, &[&["f"], args].concat());
        let data = &json["data"];
        assert_eq!(data["start"], start, "{args:?}");
        assert_eq!(data["end"], end, "{args:?}");
        assert_eq!(data["remaining_lines"], remaining, "{args:?}");
        assert_eq!(data["total_lines"], 50);
        assert_eq!(lines_of(&json).len(), end - start + 1);
        assert_eq!(json["truncated"], false);
        assert!(json["next"].is_null());
    }
    let cut = read_json(&dir, &["f", "-s", "5", "-n", "20", "--max-chars", "50"]);
    let next = json!([
        "ard",
        "read",
        "f",
        "-s",
        "8",
        "-e",
        "24",
        "--max-chars",
        "50"
    ]);
    assert_eq!(cut["next"], next);
}

#[test]
fn the_shorthand_prints_exactly_the_same() {
    let dir = directory("shorthand");
    fs::write(dir.join("f"), numbered(500)).unwrap();
    let cases: [&[&str]; 5] = [
        &["f", "-s", "10", "-e", "20"],
        &["f"],
        &["f", "--json", "--max-chars", "90"],
        &["f", "-s", "501"],
        &["missing"],
    ];
    for args in cases {
        assert_eq!(run(&dir, args), run(&dir, &[&["read"], args].concat()));
    }
    // A command name wins over the file; both long forms reach the file.
    for name in ["search", "help", "read"] {
        fs::write(dir.join(name), format!("this is {name}")).unwrap();
        let expected = [format!("this is {name}")];
        let dotted = format!("./{name}");
        assert_eq!(lines_of(&read_json(&dir, &["read", name])), expected);
        assert_eq!(lines_of(&read_json(&dir, &[&dotted])), expected);
    }
}

#[test]
fn line_breaks_and_empty_files() {
    let dir = directory("line_breaks");
    let cases: [(&str, &[&str]); 6] = [
        ("a\r\nb\r\n", &["a", "b"]),
        ("a\nb", &["a", "b"]),
        ("a\n\n", &["a", ""]),
        ("\n", &[""]),
        ("a\rb", &["a\rb"]),
        ("", &[]),
    ];
    for (content, expected) in cases {
        fs::write(dir.join("f"), content).unwrap();
        let json = read_json(&dir, &["f", "-s", "1"]);
        assert_eq!(lines_of(&json), expected, "{content:?}");
        assert_eq!(json["data"]["total_lines"], expected.len(), "{content:?}");
    }
    assert_eq!(
        stdout(&dir, &["f"]),
        "f | empty file | 0 remaining | utf-8 | not truncated\n"
    );
}

#[test]
fn positions_past_the_end_are_errors_that_give_the_size() {
    let dir = directory("past_the_end");
    fs::write(dir.join("f"), "漢字\r\nb\n").unwrap();
    fs::write(dir.join("empty"), "").unwrap();
    let cases: [(&[&str], &str); 4] = [
        (&["f", "-s", "3"], "2 lines"),
        (&["empty", "-s", "2"], "0 lines"),
        (&["f", "-s", "1", "--col", "3"], "2 columns"),
        (&["f", "-s", "2", "--col", "9"], "1 column"),
    ];
    for (args, expected) in cases {
        let output = run(&dir, &[args, &["--json"]].concat());
        let json = json_error(&output, "usage");
        let message = json["error"]["message"].as_str().unwrap();
        assert!(message.ends_with(expected), "{message}");
    }
    let json = read_json(&dir, &["f", "-s", "1", "--col", "2"]);
    assert_eq!(lines_of(&json), ["字"]);
}

/// Follows `next` from the JSON output and rebuilds the lines.
fn follow_json(dir: &Path, first: &[&str]) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut args: Vec<String> = first.iter().map(|arg| arg.to_string()).collect();
    loop {
        let args_ref: Vec<&str> = args.iter().map(String::as_str).collect();
        let json = read_json(dir, &args_ref);
        let data = &json["data"];
        let start = data["start"].as_u64().unwrap() as usize;
        for (offset, line) in lines_of(&json).into_iter().enumerate() {
            let index = start + offset - 1;
            if lines.len() == index {
                lines.push(String::new());
            }
            let known = lines[index].chars().count();
            assert_eq!(data["col"], known + 1, "no gap and no overlap");
            lines[index] += line;
        }
        let Some(next) = json["next"].as_array() else {
            return lines;
        };
        assert_eq!(next[0], "ard");
        let next = next.iter().skip(1);
        args = next.map(|arg| arg.as_str().unwrap().to_owned()).collect();
    }
}

#[test]
fn following_next_rebuilds_many_lines() {
    let dir = directory("follow_lines");
    let lines: Vec<String> = (0..2000).map(|n| format!("{n} 漢🦀\tx ")).collect();
    for (name, line_break, end) in [("many lines.txt", "\n", ""), ("-s", "\r\n", "\r\n")] {
        // One line per call is slow, so the smallest budget gets fewer lines.
        for (max_chars, count) in [("12000", 2000), ("701", 2000), ("1", 20)] {
            let lines = &lines[..count];
            fs::write(dir.join(name), lines.join(line_break) + end).unwrap();
            let rebuilt = follow_json(&dir, &["--max-chars", max_chars, "--", name]);
            assert!(rebuilt == lines, "{name} {max_chars}");
        }
    }
}

#[test]
fn following_next_rebuilds_one_long_line() {
    let dir = directory("follow_columns");
    let line = long_line();
    fs::write(dir.join("a b.min.js"), &line).unwrap();
    let first = read_json(&dir, &["a b.min.js"]);
    let expected = json!(["ard", "read", "a b.min.js", "-s", "1", "--col", "301"]);
    assert_eq!(first["next"], expected);
    for limits in [&[][..], &["--max-chars", "1234"]] {
        let rebuilt = follow_json(&dir, &[&["a b.min.js"], limits].concat());
        assert!(rebuilt == [line.as_str()], "{limits:?}");
    }
}

/// Pastes the printed commands into `sh`, as an agent would.
#[cfg(unix)]
#[test]
fn printed_commands_run_in_a_shell_and_leave_nothing_out() {
    let dir = directory("follow_text");
    let long = long_line();
    let source = ["short", &long, "", "next: not a hint", "last"];
    fs::write(dir.join("it's a $file (漢).txt"), source.join("\n")).unwrap();
    let bin = Path::new(env!("CARGO_BIN_EXE_ard")).parent().unwrap();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = [bin.to_owned()]
        .into_iter()
        .chain(std::env::split_paths(&path));
    let path = std::env::join_paths(path).unwrap();
    let is_body = |line: &&str| line.get(4..7) == Some(" | ");

    for max_chars in [12_000, 1000, 340] {
        let mut rebuilt = vec![String::new(); source.len()];
        let mut commands = vec![format!(
            r"ard 'it'\''s a $file (漢).txt' --max-chars {max_chars}"
        )];
        while let Some(command) = commands.pop() {
            let mut sh = std::process::Command::new("sh");
            common::isolate(&mut sh);
            sh.args(["-c", &command]).current_dir(&dir);
            let output = sh.env("PATH", &path).output().unwrap();
            assert!(output.status.success(), "{command}: {output:?}");
            let output = text(&output.stdout);
            let lines = output.lines().skip(1);
            let body: Vec<&str> = lines.clone().take_while(is_body).collect();
            let size: usize = body.iter().map(|line| line.chars().count() + 1).sum();
            assert!(size <= max_chars, "{size}");
            for line in &body {
                let (number, shown) = line.split_once(" | ").unwrap();
                let number: usize = number.trim().parse().unwrap();
                let cut = shown.rfind("... [truncated ");
                rebuilt[number - 1] += &shown[..cut.unwrap_or(shown.len())];
            }
            let hints = lines.skip(body.len());
            commands.extend(hints.map(|hint| hint.split_once(": ").unwrap().1.to_owned()));
        }
        assert!(rebuilt == source, "{max_chars}");
    }
}

#[test]
fn cut_lines_are_named_after_the_next_command() {
    let dir = directory("cut_lines");
    let long = "x".repeat(400);
    let content = format!("a\n{long}\nb\n{long}\n{long}\nlast\n");
    fs::write(dir.join("f"), content).unwrap();
    let hints = |args: &[&str]| {
        let output = stdout(&dir, args);
        let hints = output.lines().filter(|line| line.contains(": "));
        hints.map(str::to_owned).collect::<Vec<_>>()
    };
    assert_eq!(
        hints(&["f"]),
        [
            "next: ard read f -s 2 --col 301",
            "cut at the same column: 2 more lines",
        ]
    );
    assert_eq!(
        hints(&["f", "--max-chars", "700"]),
        [
            "next: ard read f -s 5 --max-chars 700",
            "rest of line 2: ard read f -s 2 --col 301 --max-chars 700",
            "cut at the same column: 1 more line",
        ]
    );
}

#[test]
fn header_and_hints_stay_short_and_the_command_keeps_the_whole_path() {
    let dir = directory("long_path");
    let nested: String = (0..12).map(|_| "目录name0123456789/").collect();
    fs::create_dir_all(dir.join(&nested)).unwrap();
    let path = format!("{nested}file.rs");
    fs::write(dir.join(&path), numbered(3) + &"漢".repeat(9000)).unwrap();
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(dir.join(&path))
        .unwrap();
    std::io::Write::write_all(&mut file, b"\xff").unwrap();
    let max = usize::MAX.to_string();
    let args = [
        &path,
        "-e",
        &max,
        "--max-chars",
        "350",
        "--max-line-len",
        &max,
    ];
    let output = stdout(&dir, &args);
    let extra: usize = output
        .lines()
        .filter(|line| line.get(4..7) != Some(" | "))
        .map(|line| line.replace(&path, "").chars().count() + 1)
        .sum();
    assert!(extra <= 500, "{extra}: {output}");
    let header = output.lines().next().unwrap();
    assert!(header.contains("...") && header.contains("1 invalid sequence"));
    assert!(output.contains(&format!("next: ard read {path} -s 4")));
}

#[test]
fn encodings_are_recognized() {
    let dir = directory("encodings");
    let japanese = "設定ファイルを読み込みます。\r\n二行目のテキスト\r\n";
    let chinese = "读取配置文件，然后返回结果。\n第二行文本\n";
    let mixed = "漢字 é 🦀\r\nsecond\r\n";
    let utf16 = |to_bytes: fn(u16) -> [u8; 2]| -> Vec<u8> {
        let units = "\u{feff}".encode_utf16().chain(mixed.encode_utf16());
        units.flat_map(to_bytes).collect()
    };
    let legacy = |encoding: &'static encoding_rs::Encoding, text: &str| {
        let (bytes, _, unmappable) = encoding.encode(text);
        assert!(!unmappable);
        bytes.into_owned()
    };
    let cases = [
        ("utf-8", false, mixed, mixed.into()),
        ("utf-8-bom", false, mixed, format!("\u{feff}{mixed}").into()),
        ("utf-16le", false, mixed, utf16(u16::to_le_bytes)),
        ("utf-16be", false, mixed, utf16(u16::to_be_bytes)),
        (
            "shift_jis",
            true,
            japanese,
            legacy(encoding_rs::SHIFT_JIS, japanese),
        ),
        (
            "euc-jp",
            true,
            japanese,
            legacy(encoding_rs::EUC_JP, japanese),
        ),
        ("gbk", true, chinese, legacy(encoding_rs::GBK, chinese)),
    ];
    for (name, guessed, content, bytes) in cases {
        fs::write(dir.join(name), bytes).unwrap();
        let json = read_json(&dir, &[name]);
        assert_eq!(json["data"]["encoding"], name);
        assert_eq!(json["data"]["encoding_guessed"], guessed, "{name}");
        assert_eq!(json["data"]["replacements"], 0, "{name}");
        assert_eq!(lines_of(&json), content.lines().collect::<Vec<_>>());
        let header = stdout(&dir, &[name]);
        let header = header.lines().next().unwrap();
        assert_eq!(header.contains("(guessed)"), guessed, "{header}");
    }
}

#[test]
fn damaged_utf8_stays_utf8_and_says_what_was_replaced() {
    let dir = directory("damaged_utf8");
    let lines: Vec<String> = (0..50)
        .map(|n| format!("第{n}行：服务启动完成。"))
        .collect();
    let intact = lines.join("\n");
    let insert = |at: usize, bytes: &[u8]| {
        let (before, after) = intact.as_bytes().split_at(at);
        [before, bytes, after].concat()
    };
    let middle = intact.find("第25").unwrap();
    let cases = [
        ("start", insert(0, b"\xff"), format!("\u{fffd}{intact}"), 1),
        (
            "middle",
            insert(middle, b"\xff"),
            intact.replace("第25", "\u{fffd}第25"),
            1,
        ),
        (
            "end",
            insert(intact.len(), b"\xff"),
            format!("{intact}\u{fffd}"),
            1,
        ),
        // The last character loses one of its three bytes.
        (
            "cut off",
            intact.as_bytes()[..intact.len() - 1].to_vec(),
            format!("{}\u{fffd}", intact.strip_suffix('。').unwrap()),
            1,
        ),
        // The byte splits a character, whose parts are invalid as well.
        (
            "inside",
            insert(middle + 1, b"\xff"),
            intact.replace("第25", "\u{fffd}\u{fffd}\u{fffd}\u{fffd}25"),
            4,
        ),
    ];
    for (name, bytes, expected, count) in cases {
        fs::write(dir.join(name), bytes).unwrap();
        let json = read_json(&dir, &[name]);
        assert_eq!(json["data"]["encoding"], "utf-8", "{name}");
        assert_eq!(json["data"]["encoding_guessed"], false, "{name}");
        assert_eq!(json["data"]["replacements"], count, "{name}");
        let expected: Vec<&str> = expected.split('\n').collect();
        assert_eq!(lines_of(&json), expected, "{name}");
        assert_eq!(follow_json(&dir, &[name, "--max-chars", "60"]), expected);
        // Columns count U+FFFD as one character.
        let json = read_json(&dir, &[name, "-s", "26", "--col", "3"]);
        let rest: String = expected[25].chars().skip(2).collect();
        assert_eq!(lines_of(&json), [rest], "{name}");
    }
    let header = |name: &str| {
        let output = stdout(&dir, &[name, "-n", "1"]);
        output.lines().next().unwrap().to_owned()
    };
    assert_eq!(
        header("middle"),
        "middle | lines 1-1 of 50 | 49 remaining | \
         utf-8, 1 invalid sequence in the file replaced by U+FFFD | not truncated"
    );
    assert!(header("inside").contains("4 invalid sequences"));
}

#[test]
fn short_and_mostly_ascii_legacy_text_is_not_taken_for_damaged_utf8() {
    let dir = directory("short_legacy");
    let ascii = numbered(300);
    let cases = [
        (encoding_rs::GBK, "// 配置文件\nint x;\n"),
        (encoding_rs::GBK, "# 读取配置文件并返回\n"),
        (encoding_rs::SHIFT_JIS, "// 設定ファイル\nint x;\n"),
        (encoding_rs::EUC_JP, "// 設定ファイル\nint x;\n"),
        (encoding_rs::WINDOWS_1252, "déjà vu\n"),
    ];
    for (encoding, content) in cases {
        for before in ["", &ascii] {
            let content = format!("{before}{content}");
            let (bytes, ..) = encoding.encode(&content);
            fs::write(dir.join("f"), bytes).unwrap();
            let json = read_json(&dir, &["f"]);
            let name = encoding.name().to_lowercase();
            assert_eq!(json["data"]["encoding"], name, "{content}");
            assert_eq!(json["data"]["replacements"], 0, "{content}");
            assert_eq!(lines_of(&json), content.lines().collect::<Vec<_>>());
        }
    }
}

#[test]
fn text_that_stops_being_utf8_late_in_the_file_is_read_again_from_the_start() {
    let dir = directory("late_guess");
    let ascii = numbered(20_000);
    let (tail, ..) = encoding_rs::SHIFT_JIS.encode("設定ファイルを読み込みます。");
    fs::write(dir.join("f"), [ascii.as_bytes(), &tail].concat()).unwrap();
    let json = read_json(&dir, &["f", "-n", "2"]);
    assert_eq!(json["data"]["encoding"], "shift_jis");
    assert_eq!(json["data"]["total_lines"], 20_001);
    assert_eq!(lines_of(&json), ["line 1", "line 2"]);
}

#[test]
fn binary_files_are_refused() {
    let dir = directory("binary");
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0";
    let elf = b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0\x03\0\x3e\0";
    let mut late_nul = vec![b'a'; 4095];
    late_nul.push(0);
    let cases: [(&str, &[u8]); 5] = [
        ("a.png", png),
        ("elf", elf),
        ("late nul", &late_nul),
        ("utf-32le", b"\xff\xfe\0\0a\0\0\0"),
        ("bom and nul", b"\xef\xbb\xbfa\0"),
    ];
    for (name, bytes) in cases {
        fs::write(dir.join(name), bytes).unwrap();
        let output = run(&dir, &["read", name]);
        assert_eq!(output.status.code(), Some(2), "{name}");
        assert_eq!(text(&output.stdout), "", "{name}");
        json_error(&run(&dir, &["--json", "read", name]), "binary");
    }
}

#[test]
fn what_is_not_a_regular_file_is_an_io_error() {
    let dir = directory("not_a_file");
    json_error(&run(&dir, &["--json", "."]), "io");
    json_error(&run(&dir, &["--json", "missing.rs"]), "io");
    #[cfg(unix)]
    json_error(&run(&dir, &["--json", "/dev/zero"]), "io");
}

/// macOS refuses such file names.
#[cfg(target_os = "linux")]
#[test]
fn a_path_that_is_not_utf8_can_be_read_on() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    let dir = directory("not_utf8");
    let name = OsString::from_vec(b"a \xff.txt".to_vec());
    fs::write(dir.join(&name), numbered(9)).unwrap();
    let output = |options: &[&str]| {
        let mut command = ard(&["--max-chars", "30"]);
        let command = command.arg(&name).args(options).current_dir(&dir);
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(0));
        text(&output.stdout).to_owned()
    };
    assert!(output(&[]).contains(r"next: ard read $'a \377.txt' -s 3"));
    // JSON cannot hold the path, and a mangled one would not be found.
    let json: Value = serde_json::from_str(&output(&["--json"])).unwrap();
    assert_eq!(json["truncated"], true);
    assert!(json["next"].is_null());
}

/// 256 MB, most of it one line, read in 64 MB of address space.
#[cfg(target_os = "linux")]
#[test]
fn memory_does_not_grow_with_the_file() {
    let dir = directory("memory");
    let file = dir.join("huge");
    fs::write(&file, numbered(1000)).unwrap();
    let handle = fs::OpenOptions::new().append(true).open(&file).unwrap();
    // The hole reads as NUL, which is only a sign of binary data at the start.
    handle.set_len(256 << 20).unwrap();
    for options in ["", "-s 1001", "-s 1001 --col 200000000"] {
        let script = format!("ulimit -v 65536 && exec \"$0\" huge {options}");
        let mut sh = std::process::Command::new("sh");
        common::isolate(&mut sh);
        let sh = sh.args(["-c", &script, env!("CARGO_BIN_EXE_ard")]);
        let output = sh.current_dir(&dir).output().unwrap();
        assert_eq!(text(&output.stderr), "");
        assert_eq!(output.status.code(), Some(0), "{options}");
        assert!(text(&output.stdout).contains("of 1001"));
    }
    fs::remove_file(file).unwrap();
}
