//! Tells lines that report an error from all others.
//!
//! There is no common form for them, so this is a list of what compilers, test
//! runners, package managers, loggers and CI services print. It errs in both
//! directions, which is why callers show how many lines were found and never
//! say that there was no error.

use std::sync::LazyLock;

use regex::bytes::{Captures, Regex};

/// How much a line looks like an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rank {
    Plain,
    /// Holds a word such as "failed", which may mean anything.
    Possible,
    /// Has a form that tools use to report an error.
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verdict {
    pub rank: Rank,
    /// Byte at which the reason for it starts.
    pub at: usize,
}

const PLAIN: Verdict = Verdict {
    rank: Rank::Plain,
    at: 0,
};

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("the pattern is valid")
}

fn any_of(patterns: &[&str]) -> Regex {
    regex(&patterns.join("|"))
}

/// Every line that is not plain holds one of these. Most lines hold none, and
/// looking for plain words is fast.
static HINT: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i-u:err|fail|exce|fatal|panic|crash|abort|kill|denied|refused|forbidden|unauthori|reject|unable|could|cannot|can't|not found|not exist|not ok|not rec|not sat|not raise|undefined|unresolved|unexpected|invalid|missing|mismatch|tim.{1,2}out|unsupported|conflict|violat|corrupt|terminated|trace|fault|dumped|memory|overflow|assert|sanitizer|sig[a-z]{3}|multiple def|critical|severe|emerg|alert|exit|non-?zero|\*\*\*|stopped|no such|nothing prov|no match|no space|too many|requires|went wrong|issue|___ |---- |^ *e:? |e\d{4} )|[●✕✗✖✘×❌⨯]| [EF] |\.[a-zA-Z]+[:(\[]\d",
    )
});

/// What stands before the message: a time, and the place in the program that
/// logged it.
static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"^\x{FEFF}?(?-u:(?:\[?\d{4}-\d\d-\d\d[T ]\d\d:\d\d:\d\d(?:[.,]\d+)?(?:Z|[+-]\d\d:?\d\d)?\]?[ \t]*",
        r"|\[?\d\d?:\d\d(?::\d\d)?(?:[.,]\d+)?\]?[ \t]+)?",
        r"(?:(?:DEBUG|INFO) [\w./]+:\d+:)?[ \t]*)",
    ))
});

/// The time that GitHub Actions puts before every line, after the names of job
/// and step in what `gh run view --log` prints.
static ACTIONS_TIME: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"^((?-u:[\w./(), -]+\t[\w./(), -]+\t)?)\x{FEFF}?(?-u:\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{7}Z ?)",
    )
});

/// A line of a log file proper, which stands for itself.
static RECORD: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"^(?-u:\W?\d{4}[-/]\d\d[-/]\d\d[T ]\d\d:\d\d|\[?\d\d:\d\d:\d\d|\d\d-\d\d \d\d:\d\d:\d\d",
        r"|(?:Mon|Tue|Wed|Thu|Fri|Sat|Sun|Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec) .{0,8}\d\d:\d\d:\d\d",
        r"|(?:TRACE|DEBUG|INFO|WARN|WARNING|ERROR|FATAL)\b|[EWIDF]\d{4} \d\d:|time=|ts=|\{)",
    ))
});

/// Tests that passed can have any name, such as `returns_an_error ... ok`.
static PASSED: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"\.\.\. (?:ok|ignored)\b|\bPASS(?:ED)?\b|^--- (?:PASS|SKIP)|^ok\s|^[✓✔√☑]|^Test Case .* passed",
    )
});

static FAIL: LazyLock<Regex> = LazyLock::new(|| regex("FAIL"));

/// Names of packages and files that are being worked on.
static PROGRESS: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r"^(?:Compiling|Checking|Fresh|Dirty|Download(?:ed|ing)|Install(?:ed|ing)|Collecting|",
        r"Fetching|Updating|Upgrading|Unpacking|Preparing|Adding|Locking|Copying|Creating|",
        r"copying|creating|adding|inflating|extracting|x |Get:\d)",
    ))
});

/// Also notes, which explain another line.
static WARNING: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?-u:(?:^|[\s:\[(])(?i:\w*warn(?:ing)?|note|info|help|remark|hint|suggestion|debug)(?:$|[\s:\](\[]))",
    )
});

/// `0 errors`, `failed: 0` and the like.
static NEGATED: LazyLock<Regex> = LazyLock::new(|| {
    any_of(&[
        r"(?i-u:\b(?:0|no|zero|without(?: any)?) (?:[a-z]+ )?(?:errors?|failures?|failed|failing|exceptions?|crash(?:es)?|conflicts?)\b)",
        r#"(?i-u:\b(?:errors?|failures?|failed|fail|err|exception|conflicts?)["']?\s*[:=]\s*(?:0\b|none\b|null\b|nil\b|false\b|\[\]|""|''))"#,
    ])
});

static ERROR: LazyLock<Regex> = LazyLock::new(|| {
    any_of(&[
        // `error: ...`, `a.c:1:2: fatal error: ...`, `error[E0308]: ...`,
        // `a.ts(1,2): error TS2322: ...`
        r#"(?i-u:(?:^|[\s:)\]|>"'(=])(?:error|erreur)(?:\[[\w:-]+\])?(?:\s+[a-z]{1,6}-?\d+)?\s?[:!](?:$|[^:=\x80-\xFF]))"#,
        r"(?i-u:\berrors:\s*$|^errors?(?:\s|$)|[:,]\s?error - )",
        // `a.go:5:2: undefined: x` and `a.ts[4, 38]: ...`, as compilers and
        // linters print it. A warning or a note is told apart before.
        r"^(?-u:(?:[A-Za-z]:)?[^\s:()\[\]]+\.[A-Za-z]+(?::\d+:\d+|[(\[]\d+, ?\d+[)\]]):? ?\S)|^(?-u:\S+_test\.go:\d+: )",
        // ESLint and stylelint.
        r"^\d+:\d+\s+(?:error|✖)\s",
        // `java.lang.IllegalStateException: ...`, `AssertionError [ERR]: ...`
        r#"(?-u:(?:^|[\s:("'\[<])(?:[\w$]+(?:\.|::|\$))*[\w$]*(?:Error|Exception|Failure|Fault|Panic)(?:\s\[\w+\])?:(?:$|\s))"#,
        r"(?-u:^(?:[\w$]+(?:\.|::|\$))*[A-Z][\w$]*(?:Error|Exception)$)",
        // Crashes.
        r"Traceback \(most recent call last\)|\bpanicked at\b|^panic: |^fatal: |(?i-u:\bfatal error\b|\bsegmentation fault|core dumped|out of memory|stack overflow|\bruntime error:)",
        r"\bOutOfMemory|OOMKilled|(?:Address|Leak|Thread|Memory)Sanitizer:|(?-u:\bSIG(?:SEGV|ABRT|KILL|BUS|ILL|FPE|TERM)\b)|^Killed\b|\bAborted\b|(?i-u:\bassert(?:ion)?\b.{0,80}\bfail(?:ed|ure)\b)",
        // Results of tests.
        r"\bFAILED\b|\bFAILURES?\b|^(?:--- )?FAIL\b|^not ok\b|^[✕✗✖✘×❌⨯]|^● .*(?:›|failed)|^Test Case .* failed|^\S? *Test .* recorded an issue|DID NOT RAISE|^failures:$",
        r"(?-u:^E {3,}\S|^_{3,} .* _{3,}$|^-{4} .* stdout -{4}$)|(?i-u:\b[1-9]\d*(?: \w+)? (?:failed|failures?|failing|errors?)\b|\b(?:failures|errors|failed)\s*[:=]\s*[1-9])",
        // Loggers and CI services.
        r"##\[error\]|^::error|(?i-u:\[\s*(?:error|fatal|err|critical|severe|panic)\s*\]|<error>)|(?-u:\b(?:ERROR|FATAL|CRITICAL|SEVERE|EMERG)\b)|npm (?:ERR!|error)",
        r#"(?-u:^[Ee]: |^E\d{4} \d\d:|^\d\d-\d\d \d\d:\d\d:\d\d\.\d+\s+\d+\s+\d+ [EF] )|(?i-u:\b(?:level|severity|lvl)=["']?(?:error|fatal|critical|panic)|"(?:level|severity|lvl|levelname|log\.level)"\s*:\s*"(?:error|fatal|critical|panic|err)")"#,
        // Commands that failed.
        r"(?i-u:\bexit(?:ed)?(?: with)?(?: (?:exit|non-zero|status|code|value|error))+\s?[:=]? ?-?[1-9]|\bnon-?zero (?:exit|status|code)|\b(?:command|build|compilation|job|step|task|test|tests|process) failed\b|\breturned error\b)",
        r"(?-u:^\S*make(?:\[\d+\])?: \*\*\*)|build stopped|(?i-u:command not found|is not recognized as|what went wrong|no such file or directory|permission denied|access is denied|connection refused|no space left|too many open files)",
        // Linkers and package managers.
        r"undefined reference to|unresolved external|(?i-u:undefined symbols?\b)|multiple definition of|cannot find -l|ld returned [1-9]",
        r"(?i-u:\b(?:could not|cannot|can't|unable to) (?:resolve|find|compile|determine|locate|open|load|import|connect|install|build)\b|\bfailed to\b|\bnothing provides\b|\bno match for argument\b|\bnot satisfied\b|\bunmet dependenc|\bconflicts with\b)",
    ])
});

static POSSIBLE: LazyLock<Regex> = LazyLock::new(|| {
    regex(concat!(
        r#"(?i-u:(?:^|[\s"'(\[:,=])(?:errors?|err|fail(?:s|ed|ure|ures|ing)?|exceptions?|fatal|panic(?:ked)?|"#,
        r"crash(?:ed|es)?|abort(?:ed|ing)?|killed|denied|refused|forbidden|unauthorized|rejected|unable|",
        r"could not|couldn't|cannot|can't|not found|(?:does|do) not exist|undefined|unresolved|unexpected|invalid|",
        r"missing|mismatch(?:ed)?|timed out|timeout|unsupported|conflicts?|violat\w+|corrupt\w*|terminated|",
        r#"requires [^ ]+ (?:>=|version|v?\d))(?:$|[\s"'):,;!\]]|\.(?:\s|$)))"#,
        r"|^(?-u:(?:[A-Za-z]:)?[^\s:()\[\]]+\.[A-Za-z]+:\d+:? \S)",
    ))
});

/// The bytes from which to which GitHub Actions put a time into the line.
pub fn actions_time(line: &str) -> Option<(usize, usize)> {
    // Spares other lines the search.
    let could_be = line.as_bytes().iter().take(200).any(|byte| *byte == b'Z');
    let found = ACTIONS_TIME
        .captures(line.as_bytes())
        .filter(|_| could_be)?;
    Some((found[1].len(), found[0].len()))
}

/// Whether the line is one entry of a log, so that its neighbours have nothing
/// to do with it.
pub fn is_record(line: &str) -> bool {
    RECORD.is_match(line.as_bytes())
}

/// Whether an error above does not go on in this line: it is about the next
/// test.
pub fn is_next_test(message: &str) -> bool {
    let message = message.trim_start();
    PASSED.is_match(message.as_bytes()) || message.starts_with("=== RUN")
}

pub fn judge(line: &str) -> Verdict {
    let line = line.as_bytes();
    if !HINT.is_match(line) {
        return PLAIN;
    }
    let prefix = PREFIX.find(line).map_or(0, |found| found.end());
    let message = &line[prefix..];
    if PASSED.is_match(message) && !FAIL.is_match(message) {
        return PLAIN;
    }
    // Same length, so that places in the text stay what they are.
    let message = NEGATED.replace_all(message, |found: &Captures| vec![b'_'; found[0].len()]);
    let error = ERROR.find(&message);
    let possible = || POSSIBLE.find(&message);
    let (rank, found) = if WARNING.is_match(&message) {
        (Rank::Possible, possible())
    } else if let Some(error) = error {
        (Rank::Error, Some(error))
    } else if PROGRESS.is_match(&message) {
        (Rank::Plain, None)
    } else {
        (Rank::Possible, possible())
    };
    found.map_or(PLAIN, |found| Verdict {
        rank,
        at: prefix + found.start(),
    })
}

/// The line with every number and every hash replaced: lines that differ in
/// nothing else say the same.
pub fn gist(line: &str) -> Vec<u8> {
    static VARIABLE: LazyLock<Regex> =
        LazyLock::new(|| regex(r"(?-u:\b(?:0x)?[0-9a-f]*\d[0-9a-f]*\b|\d+)"));
    let line = line.as_bytes();
    let prefix = PREFIX.find(line).map_or(0, |found| found.end());
    VARIABLE.replace_all(&line[prefix..], b"0").into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_of_common_tools_are_recognised() {
        for line in [
            // Compilers
            "error[E0308]: mismatched types",
            "error: could not compile `ard` (lib) due to 2 previous errors",
            "src/a.c:12:5: error: expected ';' before 'return'",
            "/usr/include/a.h:1:10: fatal error: b.h: No such file or directory",
            "src/a.ts(3,4): error TS2322: Type 'string' is not assignable to type 'number'.",
            "src/a.ts:3:4 - error TS2322: Type 'string' is not assignable to type 'number'.",
            "e: file:///w/A.kt:3:5 Unresolved reference 'x'.",
            "Main.java:5: error: cannot find symbol",
            "/w/App.swift:10:5: error: cannot find 'x' in scope",
            "Program.cs(3,9): error CS0103: The name 'x' does not exist in the current context",
            "/usr/bin/ld: a.o: undefined reference to `f'",
            "collect2: error: ld returned 1 exit status",
            "make[2]: *** [CMakeFiles/a.dir/build.make:76: a.o] Error 1",
            "ninja: build stopped: subcommand failed.",
            "./b.go:5:2: undefined: x",
            "    b_test.go:12: got 1, want 2",
            "src/a.py:3:80: E501 line too long (82 > 79 characters)",
            "src/a.ts[418, 38]: ' should be \"",
            "  2:10  error    'x' is defined but never used   no-unused-vars",
            "SyntaxError: Unexpected token '}'",
            // Tests
            "test budget::clips ... FAILED",
            "test result: FAILED. 3 passed; 1 failed; 0 ignored; 0 measured",
            "thread 'main' (123) panicked at src/main.rs:2:5:",
            "---- budget::clips stdout ----",
            "______________________ TestBudget.test_clips ______________________",
            "FAILED tests/test_a.py::test_b - assert 1 == 2",
            "E       assert 1 == 2",
            "E   ModuleNotFoundError: No module named 'x'",
            "=================== 1 failed, 12 passed in 0.12s ===================",
            "--- FAIL: TestSum (0.00s)",
            "FAIL\texample.com/a\t0.003s",
            "FAIL src/a.test.js",
            "  ● sum › adds numbers",
            "  ✕ adds numbers (3 ms)",
            "✘ Test adds() recorded an issue at ATests.swift:12:6: Expectation failed",
            "not ok 3 - adds numbers",
            "AssertionError [ERR_ASSERTION]: Expected values to be strictly equal:",
            "Tests:       1 failed, 2 passed, 3 total",
            "Tests run: 5, Failures: 1, Errors: 0, Skipped: 0",
            "com.example.ATest > adds FAILED",
            "Test Case '-[ATests testAdds]' failed (0.001 seconds).",
            "** TEST FAILED **",
            "  2) Failure:",
            // Crashes
            "Traceback (most recent call last):",
            "ValueError: invalid literal for int() with base 10: 'x'",
            "Exception in thread \"main\" java.lang.IllegalStateException: closed",
            "Caused by: java.io.IOException: broken",
            "panic: runtime error: index out of range [5] with length 3",
            "Segmentation fault (core dumped)",
            "fatal: not a git repository (or any of the parent directories): .git",
            "==12==ERROR: AddressSanitizer: heap-use-after-free on address 0x60",
            // Package managers and shells
            "npm ERR! code ERESOLVE",
            "npm error code E404",
            "E: Unable to locate package foo",
            "ERROR: No matching distribution found for foo==9",
            "bash: line 1: foo: command not found",
            "'foo' is not recognized as an internal or external command,",
            "FAILURE: Build failed with an exception.",
            "* What went wrong:",
            "BUILD FAILED in 3s",
            "  - nothing provides clang = 13 needed by a",
            // Logs and CI
            "2026-12-24T10:00:00.1234567Z ##[error]Process completed with exit code 1.",
            "2026-12-24 10:00:00,123 ERROR [main] a.b.C - it broke",
            "[2026-12-24 10:00:00] [error] it broke",
            "time=\"2026-12-24T10:00:00Z\" level=error msg=\"it broke\"",
            "{\"time\":\"x\",\"level\":\"error\",\"msg\":\"it broke\"}",
            "E1224 10:00:00.000000       1 reflector.go:127] it broke",
            "12-24 10:00:00.123  1000  1001 E ActivityManager: it broke",
            " 1:46.12 error[E0425]: cannot find value `x` in module `y`",
            "The command \"make\" exited with code 2.",
        ] {
            assert_eq!(judge(line).rank, Rank::Error, "{line}");
        }
    }

    #[test]
    fn words_of_errors_alone_are_only_possible_errors() {
        for line in [
            "main.yml:7: [E201] Trailing whitespace",
            "retrying after a failed attempt",
            "request 17 was rejected",
            "go: a.example/b in vendor/modules.txt requires go >= 1.23.0",
            "warning: unused `Result` that must be used, error: ignored",
            "a.c:3:4: warning: undefined behaviour",
            "  3:4  warning  Unexpected console statement  no-console",
        ] {
            assert_eq!(judge(line).rank, Rank::Possible, "{line}");
        }
    }

    #[test]
    fn lines_that_report_success_are_plain() {
        for line in [
            "",
            "   Compiling thiserror v1.0.0",
            "  Downloading https://example.com/error-chain-1.0.whl",
            "test errors::parse_error_is_reported ... ok",
            "tests/test_a.py::test_error PASSED [ 10%]",
            "  ✓ throws TypeError: when it is called twice (2 ms)",
            "ok 3 - reports an error: once",
            "--- PASS: TestError (0.00s)",
            "test result: ok. 12 passed; 0 failed; 0 ignored",
            "Tests run: 5, Failures: 0, Errors: 0, Skipped: 0",
            "Build succeeded with 0 errors",
            "no errors found",
            "a.c:3:4: note: declared here",
            "src/a.py:3:4: warning: line too long",
            "warning: field `error` is never read",
            "gcc -Wall -Werror=format-security -c error.c -o obj/error.o",
            "{\"level\":\"info\",\"error\":null}",
        ] {
            assert_eq!(judge(line).rank, Rank::Plain, "{line}");
        }
    }

    #[test]
    fn the_place_of_the_reason_is_given_in_the_line_itself() {
        let line = "2026-12-24T10:00:00.1234567Z 0 errors before, then error: x";
        let verdict = judge(line);
        assert_eq!(&line[verdict.at..], " error: x");
    }

    #[test]
    fn numbers_and_hashes_do_not_make_a_message_a_new_one() {
        let a = gist("10:00:01 a.c:12:5: error: at 0x7ffe12 in 3f2a9c1");
        assert_eq!(a, gist("10:07:59 a.c:340:1: error: at 0x7fab01 in 77de012"));
        assert_ne!(a, gist("a.c:12:5: error: at 0x7ffe12 of 3f2a9c1"));
        assert_ne!(gist("cannot find `bad`"), gist("cannot find `face`"));
    }

    #[test]
    fn entries_of_a_log_stand_for_themselves() {
        for line in [
            "2026-12-24 10:00:00,123 ERROR it broke",
            "[2026-12-24T10:00:00Z] it broke",
            "Dec 24 10:00:00 host sshd[1]: it broke",
            "ERROR: it broke",
            "{\"level\":\"error\"}",
        ] {
            assert!(is_record(line), "{line}");
        }
        assert!(!is_record("error: it broke"));
    }

    #[test]
    fn the_time_of_github_actions_is_found_with_and_without_names() {
        for (names, time, message) in [
            ("", "2026-12-24T10:00:00.1234567Z ", "error: x"),
            (
                "test (a, b)\tRun cargo test\t",
                "2026-12-24T10:00:00.1234567Z ",
                "Z",
            ),
            ("job\tstep\t", "\u{feff}2026-12-24T10:00:00.1234567Z ", ""),
        ] {
            let line = format!("{names}{time}{message}");
            let expected = (names.len(), names.len() + time.len());
            assert_eq!(actions_time(&line), Some(expected), "{line}");
        }
        for line in [
            "",
            "2026-12-24T10:00:00Z x",
            "x 2026-12-24T10:00:00.1234567Z",
        ] {
            assert_eq!(actions_time(line), None, "{line}");
        }
    }
}
