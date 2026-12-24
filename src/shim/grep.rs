//! `grep` on files: the system's grep runs with the same arguments, and only
//! its output is limited. Its patterns are a dialect of their own, so `ard`
//! never searches by itself here.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

use super::{Call, fallback, stdout_id, sys};
use crate::budget::{Budget, ClippedLine};
use crate::config::Config;

/// How to run a call whose output is limited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handling {
    /// Whether errors go to the same place as the output. They then share its
    /// pipe, which keeps their order.
    pub with_stderr: bool,
    /// Whether a line of output does not mean that there was a match, as with
    /// `-c`. The exit code is then known only at the end.
    pub lines_are_not_matches: bool,
}

impl Handling {
    /// As a number for the exit code that git_bash_shim.sh gets.
    pub fn to_bits(self) -> i32 {
        i32::from(self.with_stderr) + 2 * i32::from(self.lines_are_not_matches)
    }

    pub fn from_bits(bits: i32) -> Self {
        Self {
            with_stderr: bits & 1 != 0,
            lines_are_not_matches: bits & 2 != 0,
        }
    }
}

/// Returns `None` for a call that has to be handed over.
pub fn handling(call: &Call) -> Option<Handling> {
    // Older versions and macOS take options from this variable.
    if std::env::var_os("GREP_OPTIONS").is_some() {
        return None;
    }
    let parsed = parse(&call.args)?;
    let operands: Vec<&Path> = parsed
        .operands
        .iter()
        .map(|i| Path::new(&call.paths[*i]))
        .collect();
    // On a terminal, grep prints colors that it leaves out in a pipe.
    if sys::stdout_is_a_terminal() || could_read_own_output(&operands, parsed.recursive) {
        return None;
    }
    let stderr = sys::stream_identity(2);
    Some(Handling {
        with_stderr: stderr.is_some() && stderr == stdout_id::of_stdout(),
        lines_are_not_matches: parsed.lines_are_not_matches,
    })
}

/// When the agent collects output in a file, grep skips that file. It cannot
/// recognize it when it writes to a pipe.
fn could_read_own_output(operands: &[&Path], recursive: bool) -> bool {
    if !sys::stdout_is_a_file() {
        return false;
    }
    let stdout = stdout_id::of_stdout();
    if operands
        .iter()
        .any(|path| sys::file_identity(path) == stdout)
    {
        return true;
    }
    if !recursive {
        return false;
    }
    let Some(output) = sys::stdout_path().and_then(|path| fs::canonicalize(path).ok()) else {
        // Deleted, so no search can find it, or the path is unknown.
        return !sys::stdout_is_deleted();
    };
    let roots = if operands.is_empty() {
        &[Path::new(".")]
    } else {
        operands
    };
    let holds_output =
        |root: &&Path| fs::canonicalize(root).map_or(true, |root| output.starts_with(root));
    roots.iter().any(holds_output)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Parsed {
    /// Indexes of the files and directories among the arguments.
    operands: Vec<usize>,
    recursive: bool,
    lines_are_not_matches: bool,
}

/// Short options without a value, in GNU and BSD grep alike.
const FLAGS: &str = "EFGHILPRTUabchilnorsuvwxy";
/// Short options with a value.
const WITH_VALUE: &str = "ABCDdefm";
const LONG_FLAGS: [&str; 30] = [
    "extended-regexp",
    "fixed-strings",
    "basic-regexp",
    "perl-regexp",
    "ignore-case",
    "no-ignore-case",
    "word-regexp",
    "line-regexp",
    "no-messages",
    "invert-match",
    "byte-offset",
    "line-number",
    "line-buffered",
    "with-filename",
    "no-filename",
    "only-matching",
    "text",
    "recursive",
    "dereference-recursive",
    "files-without-match",
    "files-with-matches",
    "count",
    "initial-tab",
    "binary",
    "unix-byte-offsets",
    "color=auto",
    "colour=auto",
    "color=never",
    "colour=never",
    "no-group-separator",
];
const LONG_WITH_VALUE: [&str; 15] = [
    "regexp",
    "file",
    "max-count",
    "after-context",
    "before-context",
    "context",
    "directories",
    "devices",
    "binary-files",
    "include",
    "exclude",
    "exclude-from",
    "exclude-dir",
    "group-separator",
    "label",
];

/// Reads the arguments far enough to know that they search files and print
/// ordinary lines. Returns `None` for anything else, also for an option that
/// is not known here: `-q`, `-Z` and `-z` are left out on purpose.
fn parse(args: &[OsString]) -> Option<Parsed> {
    let mut parsed = Parsed::default();
    let mut has_pattern = false;
    let mut positionals = Vec::new();
    let mut args = args.iter().enumerate();
    while let Some((index, arg)) = args.next() {
        let bytes = arg.as_encoded_bytes();
        // An option that takes a value, and the value if it is attached.
        let mut valued: Option<(&str, Option<&str>)> = None;
        if arg == "--" {
            positionals.extend(args.map(|(index, _)| index).map(Some));
            break;
        }
        if !bytes.starts_with(b"-") {
            positionals.push(Some(index));
            continue;
        }
        if arg == "-" {
            // Standard input as a file, or a pattern.
            positionals.push(None);
            continue;
        }
        if let Some(long) = bytes.strip_prefix(b"--") {
            let long = std::str::from_utf8(long).ok()?;
            if LONG_FLAGS.contains(&long) {
                parsed.recursive |= matches!(long, "recursive" | "dereference-recursive");
                parsed.lines_are_not_matches |= matches!(long, "count" | "files-without-match");
            } else if let Some((name, value)) = long.split_once('=') {
                if !LONG_WITH_VALUE.contains(&name) {
                    return None;
                }
                valued = Some((name, Some(value)));
            } else if LONG_WITH_VALUE.contains(&long) && long != "context" {
                // BSD grep takes the value of --context only after `=`.
                valued = Some((long, None));
            } else {
                return None;
            }
        } else {
            let short = arg.to_str()?;
            for (at, option) in short.char_indices().skip(1) {
                if WITH_VALUE.contains(option) {
                    let rest = Some(&short[at + 1..]).filter(|rest| !rest.is_empty());
                    valued = Some((&short[at..=at], rest));
                    break;
                }
                // Digits are a number of context lines.
                if !FLAGS.contains(option) && !option.is_ascii_digit() {
                    return None;
                }
                parsed.recursive |= matches!(option, 'r' | 'R');
                parsed.lines_are_not_matches |= matches!(option, 'c' | 'L');
            }
        }
        if let Some((option, value)) = valued {
            let value = match value {
                Some(value) => OsStr::new(value),
                None => args.next()?.1,
            };
            has_pattern |= matches!(option, "e" | "f" | "regexp" | "file");
            parsed.recursive |= matches!(option, "d" | "directories") && value == "recurse";
        }
    }
    let operands = positionals.get(usize::from(!has_pattern)..)?;
    // `None` is standard input.
    parsed.operands = operands.iter().copied().collect::<Option<_>>()?;
    (parsed.recursive || !parsed.operands.is_empty()).then_some(parsed)
}

/// Runs the system's grep and returns the exit code. `args` starts with the
/// command name.
pub fn run(args: &[OsString], handling: Handling, config: &Config) -> io::Result<i32> {
    let program = fallback::find("grep")?;
    let (mut grep, mut output) = sys::start(&program, args, handling.with_stderr)?;
    if limit(&mut output, io::stdout(), handling, config)? {
        grep.stop();
        grep.wait()?;
        return Ok(0);
    }
    grep.wait()
}

/// Copies grep's output within the budget. Returns `true` as soon as the
/// budget is spent and a match was found: the exit code is then 0, and grep
/// need not go on. Otherwise reads to the end, where grep's own exit code
/// tells.
pub fn limit(
    input: &mut impl Read,
    mut output: impl Write,
    handling: Handling,
    config: &Config,
) -> io::Result<bool> {
    let mut limiter = Limiter::new(config);
    let mut chunk = vec![0; 64 * 1024];
    let mut shown = Vec::new();
    loop {
        let count = match input.read(&mut chunk) {
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if count == 0 {
            limiter.end_of_input(&mut shown);
        } else {
            limiter.push(&chunk[..count], &mut shown);
        }
        // Written at once, so that matches show up as grep finds them.
        output.write_all(&shown)?;
        output.flush()?;
        shown.clear();
        if count == 0 {
            return Ok(false);
        }
        if limiter.stopped && limiter.matched && !handling.lines_are_not_matches {
            return Ok(true);
        }
    }
}

/// Splits output into lines and drops what exceeds the limits. Lines within
/// the limits keep every byte, whatever their encoding.
///
/// A character is any byte that does not continue a UTF-8 sequence, plus those
/// that do.
struct Limiter {
    budget: Budget,
    /// Start of the current line, as much of it as can be shown.
    head: Vec<u8>,
    chars: usize,
    /// Whether the budget is spent and a line was dropped.
    stopped: bool,
    /// Whether there was a line that is not an error message.
    matched: bool,
}

impl Limiter {
    fn new(config: &Config) -> Self {
        Self {
            budget: Budget::new(config),
            head: Vec::new(),
            chars: 0,
            stopped: false,
            matched: false,
        }
    }

    fn push(&mut self, mut bytes: &[u8], shown: &mut Vec<u8>) {
        while let Some(end) = bytes.iter().position(|byte| *byte == b'\n') {
            self.extend(&bytes[..end]);
            self.end_line(b"\n", shown);
            bytes = &bytes[end + 1..];
        }
        self.extend(bytes);
    }

    fn end_of_input(&mut self, shown: &mut Vec<u8>) {
        if !self.head.is_empty() {
            self.end_line(b"", shown);
        }
    }

    fn extend(&mut self, bytes: &[u8]) {
        let kept = self.budget.head_chars();
        if self.chars <= kept {
            // One more than can be shown, so that the end of the last one is
            // known.
            let end = char_start(bytes, kept + 1 - self.chars).unwrap_or(bytes.len());
            self.head.extend_from_slice(&bytes[..end]);
        }
        self.chars += count_chars(bytes);
    }

    fn end_line(&mut self, line_break: &[u8], shown: &mut Vec<u8>) {
        self.matched |= !self.head.starts_with(b"grep: ");
        match self.budget.admit_chars(0, self.chars) {
            Some(count) if count == self.chars => {
                shown.extend_from_slice(&self.head);
                shown.extend_from_slice(line_break);
            }
            Some(count) => {
                let end = char_start(&self.head, count).unwrap_or(self.head.len());
                shown.extend_from_slice(&self.head[..end]);
                let marker = ClippedLine {
                    text: "",
                    truncated_chars: self.chars - count,
                };
                shown.extend_from_slice(format!("{marker}\n").as_bytes());
            }
            None if !self.stopped => {
                self.stopped = true;
                shown.extend_from_slice(self.notice().as_bytes());
            }
            None => {}
        }
        self.head.clear();
        self.chars = 0;
    }

    fn notice(&self) -> String {
        format!(
            "[ard: more output left out after {} characters; narrow the pattern or the paths]\n",
            self.budget.used()
        )
    }
}

fn starts_char(byte: u8) -> bool {
    byte & 0xC0 != 0x80
}

fn count_chars(bytes: &[u8]) -> usize {
    bytes.iter().filter(|byte| starts_char(**byte)).count()
}

/// Where character number `index`, counted from 0, starts.
fn char_start(bytes: &[u8], index: usize) -> Option<usize> {
    let mut starts = bytes
        .iter()
        .enumerate()
        .filter(|(_, byte)| starts_char(**byte));
    starts.nth(index).map(|(at, _)| at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{OnInvalid, Overrides};

    fn ask(line: &str) -> Option<Parsed> {
        let args: Vec<OsString> = line.split(' ').map(OsString::from).collect();
        parse(&args)
    }

    #[test]
    fn searches_of_files_are_recognized() {
        for (line, operands, recursive) in [
            ("x f", &[1][..], false),
            ("-n x f g", &[2, 3], false),
            ("x f -n", &[1], false),
            ("-rn x", &[], true),
            ("-R x src", &[2], true),
            ("--recursive x src", &[2], true),
            ("-d recurse x src", &[3], true),
            ("--directories=recurse x src", &[2], true),
            ("-e x f", &[2], false),
            ("-ex f", &[1], false),
            ("-f patterns f", &[2], false),
            ("-nA3 x f", &[2], false),
            ("-A 3 x f", &[3], false),
            ("-3 x f", &[2], false),
            ("-m1 -e a -e b f", &[5], false),
            ("--include=*.rs --exclude-dir target -r x .", &[5], true),
            ("--color=auto x f", &[2], false),
            ("-- -x f", &[2], false),
            ("-e - f", &[2], false),
            ("-rh x", &[], true),
            // The value of -e, not an option.
            ("-e -q f", &[2], false),
            ("-eq f", &[1], false),
        ] {
            let parsed = ask(line).unwrap_or_else(|| panic!("{line}"));
            assert_eq!(parsed.operands, operands, "{line}");
            assert_eq!(parsed.recursive, recursive, "{line}");
        }
        assert!(ask("-rc x").unwrap().lines_are_not_matches);
        assert!(ask("-L x f").unwrap().lines_are_not_matches);
        assert!(!ask("-l x f").unwrap().lines_are_not_matches);
    }

    #[test]
    fn everything_else_is_handed_over() {
        for line in [
            "x",
            "-n x",
            "-e x",
            "x -",
            "x f -",
            "-q x f",
            "-nq x f",
            "x f -q",
            "--quiet x f",
            "--silent x f",
            // GNU grep accepts unique beginnings of long options.
            "--qui x f",
            "--rec x",
            "-Z x f",
            "-lZ x f",
            "-z x f",
            "--null x f",
            "--null-data x f",
            "-V",
            "--version",
            "--help",
            "--color=always x f",
            "--color x f",
            "--context x f",
            "-O x f",
            "--unknown x f",
            "-e",
        ] {
            assert_eq!(ask(line), None, "{line}");
        }
    }

    fn config(max_chars: usize, max_line_len: usize) -> Config {
        let overrides = Overrides {
            max_chars: max_chars.try_into().ok(),
            max_line_len: max_line_len.try_into().ok(),
            max_matches: None,
            no_line_numbers: false,
            raw: false,
        };
        Config::resolve(&overrides, OnInvalid::Reject, |_| None).unwrap()
    }

    fn limited(input: &[u8], config: &Config) -> (Vec<u8>, bool) {
        let handling = Handling {
            with_stderr: false,
            lines_are_not_matches: false,
        };
        let mut output = Vec::new();
        let ended = limit(&mut &input[..], &mut output, handling, config).unwrap();
        (output, ended)
    }

    #[test]
    fn output_within_the_limits_keeps_every_byte() {
        for input in [
            &b""[..],
            b"\n",
            b"a\n",
            b"no line break",
            b"a\r\nb\r\n\n\nc",
            b"\xff\xfe\x80\x80\n\x80",
            b"nul\0nul\n",
            "f:漢字🦀\n".as_bytes(),
        ] {
            assert_eq!(limited(input, &config(1000, 300)), (input.to_vec(), false));
        }
    }

    #[test]
    fn long_lines_are_cut_between_characters() {
        let line = "漢".repeat(500);
        let (output, ended) = limited(format!("{line}\nnext\n").as_bytes(), &config(5000, 10));
        let expected = format!("{}... [truncated 490 chars]\nnext\n", "漢".repeat(10));
        assert_eq!(String::from_utf8(output).unwrap(), expected);
        assert!(!ended);
    }

    #[test]
    fn a_line_split_over_reads_gives_the_same_output() {
        let input = "é漢🦀x".repeat(40) + "\nshort\n" + &"y".repeat(90);
        let config = config(400, 60);
        let (whole, _) = limited(input.as_bytes(), &config);
        for size in 1..9 {
            let mut limiter = Limiter::new(&config);
            let mut output = Vec::new();
            for piece in input.as_bytes().chunks(size) {
                limiter.push(piece, &mut output);
                assert!(limiter.head.len() <= 4 * 62);
            }
            limiter.end_of_input(&mut output);
            assert_eq!(output, whole, "{size}");
        }
    }

    #[test]
    fn output_stops_at_the_budget_and_says_so() {
        let input = "0123456789\n".repeat(100);
        let (output, ended) = limited(input.as_bytes(), &config(33, 300));
        let output = String::from_utf8(output).unwrap();
        let rest = output.strip_prefix(&input[..33]).unwrap();
        assert!(
            rest.starts_with("[ard: ") && rest.ends_with("]\n"),
            "{rest}"
        );
        assert_eq!(rest.lines().count(), 1);
        assert!(ended);
        // Exactly the budget leaves nothing out.
        assert_eq!(
            limited(&input.as_bytes()[..33], &config(33, 300)).0.len(),
            33
        );
    }

    #[test]
    fn error_messages_alone_are_not_a_match() {
        let input = "grep: a: Permission denied\n".repeat(100);
        assert!(!limited(input.as_bytes(), &config(60, 300)).1);
        let input = input + "a:match\n";
        assert!(limited(input.as_bytes(), &config(60, 300)).1);
    }
}
