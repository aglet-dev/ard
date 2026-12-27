//! Commands that continue truncated output.

use std::ffi::{OsStr, OsString};
use std::num::NonZeroUsize;
use std::path::Path;

use crate::config::Overrides;
use crate::elsewhere;
use crate::errors::Lines;

/// Where hidden text starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resume {
    /// At a whole line. `end` repeats the last line that was asked for.
    Line { start: usize, end: Option<usize> },
    /// Inside one line.
    Column { line: usize, col: usize },
    /// A line that was cut and has to be read again as a whole.
    Whole { line: usize, width: usize },
    /// In an outline, after this many symbols.
    Symbols { skip: usize },
    /// At a signature that was cut. `width` is set if its lines are longer than
    /// the line limit.
    Signature { lines: Lines, width: Option<usize> },
}

impl Resume {
    /// The argument vector, starting with `ard`. Limits given as options are
    /// repeated; those from the environment still apply by themselves.
    pub fn args(&self, path: &Path, limits: &Overrides) -> Vec<OsString> {
        let mut args = match self {
            Self::Line { .. }
            | Self::Column { .. }
            | Self::Whole { .. }
            | Self::Signature { .. } => read_args(path),
            Self::Symbols { .. } => outline_args(path),
        };
        let mut option = |name: &str, value: usize| {
            args.push(name.into());
            args.push(value.to_string().into());
        };
        let mut max_line_len = None;
        let mut is_read = false;
        match *self {
            Self::Line { start, end } => {
                is_read = true;
                option("-s", start);
                if let Some(end) = end {
                    option("-e", end);
                }
                max_line_len = limits.max_line_len;
            }
            Self::Signature { lines, width } => {
                option("-s", lines.start);
                option("-e", lines.end);
                let width = width.and_then(NonZeroUsize::new);
                max_line_len = width.or(limits.max_line_len);
            }
            Self::Column { line, col } => {
                is_read = true;
                option("-s", line);
                option("--col", col);
            }
            Self::Whole { line, width } => {
                is_read = true;
                option("-s", line);
                option("-e", line);
                max_line_len = NonZeroUsize::new(width);
            }
            Self::Symbols { skip } => {
                option("--skip", skip);
                max_line_len = limits.max_line_len;
            }
        }
        if let Some(max_chars) = limits.max_chars {
            option("--max-chars", max_chars.get());
        }
        if let Some(max_line_len) = max_line_len {
            option("--max-line-len", max_line_len.get());
        }
        if is_read && limits.raw {
            args.push("--raw".into());
        }
        if is_read && limits.no_line_numbers {
            args.push("-N".into());
        }
        args
    }
}

/// Repeats the limits that were given as options.
pub(crate) fn push_limits(args: &mut Vec<OsString>, limits: &Overrides) {
    let limits = [
        ("--max-chars", limits.max_chars),
        ("--max-line-len", limits.max_line_len),
    ];
    for (name, value) in limits {
        if let Some(value) = value {
            args.extend([name.into(), value.to_string().into()]);
        }
    }
}

pub fn read_args(path: &Path) -> Vec<OsString> {
    vec!["ard".into(), "read".into(), operand(path)]
}

pub fn outline_args(path: &Path) -> Vec<OsString> {
    vec!["ard".into(), "outline".into(), operand(path)]
}

/// A part of JSON and the like by its whole path.
pub fn part_args(path: &Path, name: &str) -> Vec<OsString> {
    vec!["ard".into(), "symbol".into(), operand(path), name.into()]
}

/// Selects one of several symbols with the same name.
pub fn symbol_args(path: &Path, name: &str, line: usize) -> Vec<OsString> {
    let line = line.to_string();
    vec![
        "ard".into(),
        "symbol".into(),
        operand(path),
        name.into(),
        "--line".into(),
        line.into(),
    ]
}

/// Keeps a path that starts with a dash from being read as an option.
pub(crate) fn operand(path: &Path) -> OsString {
    if path.as_os_str().as_encoded_bytes().starts_with(b"-") {
        Path::new(".").join(path).into()
    } else {
        path.into()
    }
}

/// Joins arguments into a command line that can be pasted into a shell.
/// Returns `None` if an argument cannot be written as text.
#[cfg(not(windows))]
pub fn command_line(args: &[OsString]) -> Option<String> {
    let args = elsewhere::command(args);
    let quoted: Vec<String> = args.iter().map(|arg| quote(arg)).collect();
    Some(quoted.join(" "))
}

/// Quotes for sh, bash and zsh.
#[cfg(not(windows))]
fn quote(arg: &OsStr) -> String {
    let is_plain = |c: char| c.is_alphanumeric() || "_-./:@%+=,".contains(c);
    match arg.to_str() {
        Some(text) if !text.is_empty() && text.chars().all(is_plain) => text.to_owned(),
        Some(text) => format!("'{}'", text.replace('\'', r"'\''")),
        None => shell_word(arg),
    }
}

/// Spells out bytes that are not printable ASCII, which bash and zsh
/// understand. Fits any argument, on one line.
#[cfg(not(windows))]
pub(crate) fn shell_word(arg: &OsStr) -> String {
    let escape = |byte: &u8| match byte {
        b'\'' | b'\\' => format!("\\{}", char::from(*byte)),
        b' '..=b'~' => char::from(*byte).to_string(),
        _ => format!("\\{byte:03o}"),
    };
    let bytes = arg.as_encoded_bytes();
    format!("$'{}'", bytes.iter().map(escape).collect::<String>())
}

/// No shell on Windows can name such a file. Its name is only made printable.
#[cfg(windows)]
pub(crate) fn shell_word(arg: &OsStr) -> String {
    crate::reader::on_one_line(&arg.to_string_lossy())
}

#[cfg(windows)]
pub fn command_line(args: &[OsString]) -> Option<String> {
    let args = elsewhere::command(args);
    let quoted: Option<Vec<String>> = args.iter().map(|arg| quote(arg)).collect();
    Some(quoted?.join(" "))
}

/// Double quotes work in cmd, PowerShell and Git Bash, which would drop bare
/// backslashes. The last two expand `$` and backticks there, so such an
/// argument gets single quotes, which cmd does not know. So does a pattern
/// with a double quote or with a backslash that would escape something.
#[cfg(windows)]
fn quote(arg: &OsStr) -> Option<String> {
    let text = arg.to_str()?;
    if text.contains('"') || text.contains(r"\\") || text.ends_with('\\') {
        return (!text.contains('\'')).then(|| format!("'{text}'"));
    }
    let is_plain = |c: char| c.is_alphanumeric() || "_-./:+".contains(c);
    Some(if !text.is_empty() && text.chars().all(is_plain) {
        text.to_owned()
    } else if text.contains(['$', '`']) && !text.contains('\'') {
        format!("'{text}'")
    } else {
        format!("\"{text}\"")
    })
}

/// The arguments as strings for JSON, or `None` if one is not valid Unicode:
/// a command with a mangled path would only fail.
pub fn json_args(args: &[OsString]) -> Option<Vec<String>> {
    elsewhere::command(args)
        .iter()
        .map(|arg| arg.to_str().map(str::to_owned))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(path: &str, resume: Resume, limits: &Overrides) -> String {
        command_line(&resume.args(Path::new(path), limits)).unwrap()
    }

    #[test]
    fn commands_follow_the_documented_form() {
        let none = Overrides::default();
        let lines = |end| Resume::Line { start: 201, end };
        let column = || Resume::Column { line: 1, col: 301 };
        assert_eq!(
            line("src/a.rs", lines(None), &none),
            "ard read src/a.rs -s 201"
        );
        assert_eq!(
            line("src/a.rs", lines(Some(900)), &none),
            "ard read src/a.rs -s 201 -e 900"
        );
        assert_eq!(
            line("bundle.min.js", column(), &none),
            "ard read bundle.min.js -s 1 --col 301"
        );
        let limits = Overrides {
            max_chars: 500.try_into().ok(),
            max_line_len: 80.try_into().ok(),
            max_matches: None,
            no_line_numbers: false,
            raw: false,
        };
        assert_eq!(
            line("a", lines(None), &limits),
            "ard read a -s 201 --max-chars 500 --max-line-len 80"
        );
        assert_eq!(
            line("a", column(), &limits),
            "ard read a -s 1 --col 301 --max-chars 500"
        );
    }

    #[test]
    fn a_path_that_looks_like_an_option_gets_a_prefix() {
        let args = Resume::Line {
            start: 2,
            end: None,
        }
        .args(Path::new("-s"), &Overrides::default());
        assert_eq!(Path::new(&args[2]), Path::new(".").join("-s"));
    }

    #[cfg(unix)]
    #[test]
    fn sh_gets_back_every_quoted_argument() {
        use std::os::unix::ffi::OsStrExt;
        let names = [
            "a b.rs",
            "it's $HOME `id` \"x\" \\n",
            "~",
            "*",
            "漢 字.rs",
            "two\nlines",
            "a&b;c|d",
            "#x",
            "",
        ];
        for name in names {
            let script = format!("printf %s {}", quote(OsStr::new(name)));
            let output = std::process::Command::new("sh")
                .args(["-c", &script])
                .output()
                .unwrap();
            assert_eq!(output.stdout, name.as_bytes(), "{script}");
        }
        assert_eq!(quote(OsStr::from_bytes(b"a'\\\xff1 ")), r"$'a\'\\\3771 '");
        assert_eq!(quote(OsStr::new("目录/a.rs")), "目录/a.rs");
    }

    #[cfg(windows)]
    #[test]
    fn windows_paths_are_quoted_for_the_common_shells() {
        for (name, quoted) in [
            ("src/a.rs", "src/a.rs"),
            (r"src\a.rs", r#""src\a.rs""#),
            ("a b.rs", r#""a b.rs""#),
            ("$x.rs", "'$x.rs'"),
            (r#""a\s"#, r#"'"a\s'"#),
            (r"a\\b", r"'a\\b'"),
        ] {
            assert_eq!(quote(OsStr::new(name)).unwrap(), quoted);
        }
    }
}
