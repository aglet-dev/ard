//! `sed -n` with one address and `p`, the common way to print a range.

use std::ffi::OsString;

use super::{Request, is_file_operand, number};
use crate::reader::Selection;

pub(super) fn request(args: &[OsString]) -> Option<Request> {
    let [option, script, file] = args else {
        return None;
    };
    if option != "-n" || !is_file_operand(file) {
        return None;
    }
    let selection = parse(script.to_str()?)?;
    Some(Request { file: 2, selection })
}

/// `Np`, `A,Bp` or `A,$p`.
fn parse(script: &str) -> Option<Selection> {
    let address = script.strip_suffix('p')?;
    let (start, end) = match address.split_once(',') {
        None => {
            let line = number(address)?;
            (line, Some(line))
        }
        Some((start, "$")) => (number(start)?, None),
        Some((start, end)) => (number(start)?, Some(number(end)?)),
    };
    // With the end before the start, sed prints one line.
    if end.is_some_and(|end| end < start) {
        return None;
    }
    Some(Selection::Lines { start, end })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_ranges_are_understood() {
        let lines = |start, end| Some(Selection::Lines { start, end });
        for (script, expected) in [
            ("5p", lines(5, Some(5))),
            ("10,20p", lines(10, Some(20))),
            ("7,7p", lines(7, Some(7))),
            ("10,$p", lines(10, None)),
        ] {
            assert_eq!(parse(script), expected, "{script}");
        }
        for script in [
            "",
            "p",
            "$p",
            "0p",
            "0,5p",
            "20,10p",
            "5,+3p",
            "5,~3p",
            "1~2p",
            "5",
            "5pp",
            "5p;6p",
            "5 p",
            " 5p",
            "+5p",
            "-5p",
            "/x/p",
            "1,/x/p",
            "5,p",
            ",5p",
            "1,2,3p",
            "5!p",
            "5q",
            "1,5p\n",
            "99999999999999999999p",
            "٣p",
        ] {
            assert_eq!(parse(script), None, "{script}");
        }
    }

    #[test]
    fn options_and_files_must_match_exactly() {
        let ask = |args: &[&str]| {
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            request(&args).is_some()
        };
        assert!(ask(&["-n", "1,5p", "f"]));
        for args in [
            &["1,5p", "f"][..],
            &["-n", "1,5p"],
            &["-n", "1,5p", "-"],
            &["-n", "1,5p", "-i"],
            &["-n", "1,5p", ""],
            &["-n", "1,5p", "a", "b"],
            &["-i", "1,5p", "f"],
            &["-n", "-e", "1,5p", "f"],
            &["-ne", "1,5p", "f"],
            &["-n", "f", "1,5p"],
        ] {
            assert!(!ask(args), "{args:?}");
        }
    }
}
