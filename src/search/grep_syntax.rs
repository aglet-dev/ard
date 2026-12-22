//! Patterns written for grep, where `\|` means "or" and `(` means itself.

/// Rewrites a basic regular expression, the default syntax of GNU grep, into
/// the syntax used here: `| ( ) { } + ?` swap their plain and escaped meaning.
pub fn from_grep(pattern: &str) -> String {
    let mut out = String::new();
    let mut chars = pattern.chars().peekable();
    let mut at_start = true;
    while let Some(c) = chars.next() {
        let was_at_start = std::mem::replace(&mut at_start, false);
        match c {
            '\\' => match chars.next() {
                Some(next @ ('|' | '(' | ')' | '{' | '}' | '+' | '?')) => {
                    out.push(next);
                    at_start = matches!(next, '|' | '(');
                }
                Some(next) => out.extend(['\\', next]),
                None => out.push('\\'),
            },
            '|' | '(' | ')' | '{' | '}' | '+' | '?' => out.extend(['\\', c]),
            // Nothing to repeat yet.
            '*' if was_at_start => out += r"\*",
            '^' => {
                out.push(c);
                at_start = was_at_start;
            }
            '[' => {
                out.push(c);
                copy_brackets(&mut chars, &mut out);
            }
            _ => out.push(c),
        }
    }
    out
}

/// Copies the rest of `[...]`, where a leading `]` and those of `[:alpha:]` do
/// not end it.
fn copy_brackets(chars: &mut std::iter::Peekable<std::str::Chars>, out: &mut String) {
    out.extend(chars.next_if_eq(&'^'));
    out.extend(chars.next_if_eq(&']'));
    while let Some(c) = chars.next() {
        out.push(c);
        if c == ']' {
            return;
        }
        if c == '[' && chars.next_if_eq(&':').is_some() {
            out.push(':');
            for c in chars.by_ref() {
                out.push(c);
                if c == ']' {
                    break;
                }
            }
        }
    }
}

/// Whether the pattern holds an escape that only makes sense in grep: `\|`, a
/// count like `\{2,3\}`, or `\+` and `\?` after something that is often
/// repeated. `i\+\+` is a fine pattern here.
pub fn looks_like_grep(pattern: &str) -> bool {
    let mut before = "";
    let mut rest = pattern;
    while let Some(index) = rest.find('\\') {
        let plain = &rest[..index];
        let Some(escaped) = rest[index + 1..].chars().next() else {
            return false;
        };
        let after = &rest[index + 1 + escaped.len_utf8()..];
        let repeats = plain.ends_with([']', '.', ')'])
            || (plain.is_empty() && matches!(before, "w" | "s" | "d" | "S" | "W" | "D" | ")"));
        let found = match escaped {
            '|' => true,
            '+' | '?' => repeats,
            '{' => after.split_once(r"\}").is_some_and(|(count, _)| {
                !count.is_empty() && count.chars().all(|c| c.is_ascii_digit() || c == ',')
            }),
            _ => false,
        };
        if found {
            return true;
        }
        before = &rest[index + 1..index + 1 + escaped.len_utf8()];
        rest = after;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_and_escaped_operators_swap() {
        for (grep, expected) in [
            (r"foo\|bar", "foo|bar"),
            ("foo(", r"foo\("),
            (r"f(\|g(", r"f\(|g\("),
            (r"\(a\|b\)*c\{2,3\}", "(a|b)*c{2,3}"),
            (r"a\+ b\?", "a+ b?"),
            ("x+y", r"x\+y"),
            (r"\w\.\\|", r"\w\.\\\|"),
            (r"*a\|*b", r"\*a|\*b"),
            ("^*a", r"^\*a"),
            ("[(|)]", "[(|)]"),
            ("[]|]+", r"[]|]\+"),
            ("[^]|]|", r"[^]|]\|"),
            ("[[:alpha:]|]|", r"[[:alpha:]|]\|"),
            ("a\\", "a\\"),
            ("[ab", "[ab"),
        ] {
            assert_eq!(from_grep(grep), expected, "{grep}");
        }
    }

    #[test]
    fn grep_escapes_are_told_from_literal_ones() {
        for pattern in [
            r"foo\|bar",
            r"a\{3\}",
            r"a\{1,\}",
            r"[0-9]\+",
            r"\w\+x",
            r".\?",
            r"\(a\)\+",
        ] {
            assert!(looks_like_grep(pattern), "{pattern}");
        }
        for pattern in [
            "foo|bar",
            r"foo\(bar\)",
            r"i\+\+",
            r"a\\|b",
            r"\{x\}",
            r"\{\}",
            r"what\?",
            r"\.\?",
            "a\\",
            "漢\\漢",
        ] {
            assert!(!looks_like_grep(pattern), "{pattern}");
        }
    }
}
