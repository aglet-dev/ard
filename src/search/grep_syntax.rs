//! Patterns written for grep, where `\|` means "or" and `(` means itself.

/// What a pattern may have meant for grep, in the syntax used here. The most
/// likely meaning comes first; each one differs from the pattern itself.
///
/// The first is that of a basic regular expression, the default syntax of GNU
/// grep, where `| ( ) { } + ?` are operators when escaped. But patterns mix the
/// two syntaxes: in `a \{\|b \{` only `\|` is meant as an operator. So an
/// escape that does nothing useful as an operator stays as it is.
///
/// In the second, characters that are not escaped are operators too, as in
/// `(foo\|bar)+`.
pub fn readings(pattern: &str) -> Vec<String> {
    let tokens = tokens(pattern);
    let mut readings = vec![translate(&tokens, true), translate(&tokens, false)];
    readings.dedup();
    readings.retain(|reading| reading != pattern);
    readings
}

/// Whether `\|` stands somewhere outside of `[...]`.
pub fn has_escaped_or(pattern: &str) -> bool {
    tokens(pattern).contains(&Token::Escaped('|'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    Escaped(char),
    Plain(char),
    /// `[...]`, which means the same in both.
    Class(&'a str),
}

fn tokens(pattern: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut chars = pattern.chars();
    loop {
        let rest = chars.as_str();
        let Some(c) = chars.next() else {
            return tokens;
        };
        tokens.push(match c {
            '\\' => chars.next().map_or(Token::Plain(c), Token::Escaped),
            '[' => {
                let (class, after) = rest.split_at(class_length(rest));
                chars = after.chars();
                Token::Class(class)
            }
            _ => Token::Plain(c),
        });
    }
}

/// Length of the `[...]` at the start of `text`, where a leading `]`, an
/// escaped one and those of `[:alpha:]` do not end it.
fn class_length(text: &str) -> usize {
    let mut rest = &text[1..];
    rest = rest.strip_prefix('^').unwrap_or(rest);
    rest = rest.strip_prefix(']').unwrap_or(rest);
    while let Some(index) = rest.find(['\\', '[', ']']) {
        let found = &rest[index..];
        let length = match found.as_bytes()[0] {
            b']' => return text.len() - found.len() + 1,
            b'\\' => 1 + found[1..].chars().next().map_or(0, char::len_utf8),
            _ if found.starts_with("[:") => found.find(']').map_or(found.len(), |end| end + 1),
            _ => 1,
        };
        rest = &found[length..];
    }
    text.len()
}

fn translate(tokens: &[Token], plain_is_literal: bool) -> String {
    let is_operator = escaped_operators(tokens);
    let mut out = String::new();
    // Nothing stands here yet that could be repeated.
    let mut at_start = true;
    for (index, token) in tokens.iter().enumerate() {
        let was_at_start = std::mem::replace(&mut at_start, false);
        match *token {
            Token::Escaped(c @ ('+' | '?')) if was_at_start => out.extend(['\\', c]),
            Token::Escaped(c) if is_operator[index] => {
                out.push(c);
                at_start = matches!(c, '|' | '(');
            }
            Token::Escaped(c) => out.extend(['\\', c]),
            Token::Plain('|' | '(' | ')' | '{' | '}' | '+' | '?') if plain_is_literal => {
                let Token::Plain(c) = *token else { continue };
                out.extend(['\\', c]);
            }
            Token::Plain('*') if was_at_start => out += r"\*",
            Token::Plain(c) => {
                out.push(c);
                at_start = matches!(c, '|' | '(') || (c == '^' && was_at_start);
            }
            Token::Class(class) => out += class,
        }
    }
    out
}

/// For each token, whether it is an escaped character that makes sense as an
/// operator of grep.
fn escaped_operators(tokens: &[Token]) -> Vec<bool> {
    use Token::{Escaped, Plain};
    let mut is_operator = vec![false; tokens.len()];
    // The groups that are open: where each starts, and whether it has a `\|`.
    let mut open: Vec<(usize, bool)> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let before = index.checked_sub(1).map(|before| tokens[before]);
        let after = tokens.get(index + 1).copied();
        match token {
            Escaped('|') => {
                is_operator[index] = true;
                if let Some((_, has_or)) = open.last_mut() {
                    *has_or = true;
                }
            }
            // `i\+\+` is about the characters: nobody repeats a repetition.
            Escaped('+' | '?') => {
                is_operator[index] = before != Some(*token) && after != Some(*token);
            }
            Escaped('{') => {
                if let Some(length) = count_length(&tokens[index..]) {
                    is_operator[index] = index > 0;
                    is_operator[index + length - 1] = index > 0;
                }
            }
            Escaped('(') => open.push((index, false)),
            Escaped(')') => {
                let Some((start, has_or)) = open.pop() else {
                    continue;
                };
                let is_repeated = matches!(after, Some(Plain('*') | Escaped('+' | '?')))
                    || count_length(&tokens[index + 1..]).is_some();
                // `get\(\)` and `if \(x\)` are about the characters, while
                // `\(foo\)\|\(bar\)` has groups, needless as they are.
                let is_whole_branch = index > start + 1
                    && matches!(
                        start.checked_sub(1).map(|before| tokens[before]),
                        None | Some(Escaped('|' | '(') | Plain('^'))
                    );
                if has_or || is_repeated || is_whole_branch {
                    is_operator[start] = true;
                    is_operator[index] = true;
                }
                if let Some((_, outer_has_or)) = open.last_mut() {
                    *outer_has_or |= has_or;
                }
            }
            _ => {}
        }
    }
    is_operator
}

/// Number of tokens in a count like `\{2,3\}` at the start.
fn count_length(tokens: &[Token]) -> Option<usize> {
    use Token::{Escaped, Plain};
    let (Escaped('{'), rest) = tokens.split_first()? else {
        return None;
    };
    let is_count = |token: &&Token| matches!(token, Plain(c) if c.is_ascii_digit() || *c == ',');
    let digits = rest.iter().take_while(is_count).count();
    (digits > 0 && rest.get(digits) == Some(&Escaped('}'))).then_some(digits + 2)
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
            ("[(|)]+", r"[(|)]\+"),
            ("[]|]+", r"[]|]\+"),
            ("[^]|]|", r"[^]|]\|"),
            ("[[:alpha:]|]|", r"[[:alpha:]|]\|"),
            (r"[^\]|]|", r"[^\]|]\|"),
            ("[ab|(", "[ab|("),
            ("a|\\", r"a\|\"),
        ] {
            let expected = (expected != grep).then_some(expected);
            let readings = readings(grep);
            assert_eq!(readings.first().map(String::as_str), expected, "{grep}");
        }
    }

    #[test]
    fn escapes_that_are_right_here_stay_next_to_an_escaped_or() {
        for (mixed, expected) in [
            (
                r"ToolFinished \{\|ToolStarted \{",
                r"ToolFinished \{|ToolStarted \{",
            ),
            (r"\}\|x\{id\}", r"\}|x\{id\}"),
            (r"a\{\|b{", r"a\{|b\{"),
            (r"foo\(\|bar\(", r"foo\(|bar\("),
            (r"\)\|x", r"\)|x"),
            (r"get\(\)\|set\(x\)", r"get\(\)|set\(x\)"),
            (r"if \(a\|b\)\|c", "if (a|b)|c"),
            (r"\(foo\)\|\(bar\)", "(foo)|(bar)"),
            (r"\(\(a\|b\)c\)d", "((a|b)c)d"),
            (r"i\+\+\|x\?\?", r"i\+\+|x\?\?"),
            (r"\+1\|\?", r"\+1|\?"),
            (r"a\.b\|\[c\]\|\$d", r"a\.b|\[c\]|\$d"),
        ] {
            assert_eq!(readings(mixed)[0], expected, "{mixed}");
        }
        // What is not escaped may be meant as it works here.
        for (mixed, expected) in [
            (r"\w+\|\d+", [r"\w\+|\d\+", r"\w+|\d+"]),
            (r"(a\|b)\{", [r"\(a|b\)\{", r"(a|b)\{"]),
        ] {
            assert_eq!(readings(mixed), expected, "{mixed}");
        }
        for same in ["foo", r"[a\|b]", r"a\{", r"\\"] {
            assert_eq!(readings(same), [""; 0], "{same}");
        }
        assert!(has_escaped_or(r"a\|b"));
        assert!(!has_escaped_or(r"[a\|b]\\|c"));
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
