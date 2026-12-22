//! `cat`, `head` and `tail` of one file.

use std::ffi::OsString;

use super::{Request, is_file_operand, number};
use crate::reader::Selection;

/// Lines that `head` and `tail` print by default.
const DEFAULT_COUNT: &str = "10";

pub(super) fn request(command: &str, args: &[OsString]) -> Option<Request> {
    let (file, options) = args.split_last()?;
    if !is_file_operand(file) {
        return None;
    }
    let options: Option<Vec<&str>> = options.iter().map(|arg| arg.to_str()).collect();
    let options = options?;
    let selection = match command {
        "cat" => match options[..] {
            [] | ["-n"] => Selection::Lines {
                start: 1,
                end: None,
            },
            _ => return None,
        },
        "head" => Selection::Lines {
            start: 1,
            end: Some(number(count(&options)?)?),
        },
        "tail" => {
            let count = count(&options)?;
            match count.strip_prefix('+') {
                Some(start) => Selection::Lines {
                    start: number(start)?,
                    end: None,
                },
                None => Selection::Last {
                    count: number(count)?,
                },
            }
        }
        _ => return None,
    };
    Some(Request {
        file: args.len() - 1,
        selection,
    })
}

/// The value of `-n N`, `-nN` or `-N`, as text.
fn count<'a>(options: &[&'a str]) -> Option<&'a str> {
    match options {
        [] => Some(DEFAULT_COUNT),
        ["-n", count] => Some(count),
        [option] => {
            let option = option.strip_prefix('-')?;
            match option.strip_prefix('n') {
                Some(count) => Some(count),
                None => Some(option).filter(|count| !count.starts_with('+')),
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(line: &str) -> Option<Selection> {
        let mut words = line.split(' ');
        let command = words.next().unwrap();
        let args: Vec<OsString> = words.map(OsString::from).collect();
        request(command, &args).map(|request| {
            assert_eq!(args[request.file], "f");
            request.selection
        })
    }

    #[test]
    fn listed_forms_are_understood() {
        let lines = |end| Selection::Lines { start: 1, end };
        let from = |start| Selection::Lines { start, end: None };
        for (line, expected) in [
            ("cat f", lines(None)),
            ("cat -n f", lines(None)),
            ("head f", lines(Some(10))),
            ("head -n 25 f", lines(Some(25))),
            ("head -n25 f", lines(Some(25))),
            ("head -25 f", lines(Some(25))),
            ("tail f", Selection::Last { count: 10 }),
            ("tail -n 25 f", Selection::Last { count: 25 }),
            ("tail -n25 f", Selection::Last { count: 25 }),
            ("tail -25 f", Selection::Last { count: 25 }),
            ("tail -n +25 f", from(25)),
            ("tail -n+25 f", from(25)),
        ] {
            assert_eq!(ask(line), Some(expected), "{line}");
        }
    }

    #[test]
    fn everything_else_is_not() {
        for line in [
            "cat",
            "cat -",
            "cat f g",
            "cat -b f",
            "cat -A f",
            "cat -- f",
            "cat -n -n f",
            "cat -u f",
            "cat f -n",
            "head -n 0 f",
            "head -0 f",
            "head -n -5 f",
            "head -n +5 f",
            "head -c 10 f",
            "head -n 5k f",
            "head -5c f",
            "head -q f",
            "head -n 5",
            "head -n 5 -",
            "head -5 f g",
            "head -n f",
            "head -v -n 5 f",
            "head --lines=5 f",
            "tail -f f",
            "tail -n +0 f",
            "tail -n ++5 f",
            "tail -n + f",
            "tail -n -5 f",
            "tail -+5 f",
            "tail -5f f",
            "tail -5 f g",
            "tail - f",
            "tail -n f",
            "tail +5 f",
            "tail -c 10 f",
            "tail -F f",
            "tail -r f",
            "tail -n 5 -f f",
            "tail -f -n 5 f",
        ] {
            assert_eq!(ask(line), None, "{line}");
        }
    }
}
