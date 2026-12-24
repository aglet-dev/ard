//! Functions of shell scripts that Tree-sitter gives up on.
//!
//! The grammar is that of Bash. After syntax it does not know, such as that of
//! Zsh, it can lose the functions that follow. In such a file, they are also
//! looked for by the way they are written: a line with the name, and a line
//! with nothing but the closing bracket in the same column.

use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Function {
    pub name: Range<usize>,
    pub range: Range<usize>,
    /// Where the opening bracket is.
    pub body: usize,
}

pub fn functions(text: &str) -> Vec<Function> {
    let mut found = Vec::new();
    let mut lines = lines(text);
    while let Some((start, line)) = lines.next() {
        if let Some(function) = function(text, start, line) {
            found.push(function);
        } else if let Some(mark) = heredoc(line) {
            // Often a script inside the script.
            lines.by_ref().find(|(_, line)| line.trim() == mark);
        }
    }
    found
}

/// Each line with its start.
fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut at = 0;
    text.split_inclusive('\n').map(move |line| {
        let start = at;
        at += line.len();
        (start, line)
    })
}

/// A function whose name is in this line.
fn function(text: &str, start: usize, line: &str) -> Option<Function> {
    let content = line.trim_start();
    let indent = &line[..line.len() - content.len()];
    let after = content.strip_prefix("function ");
    let named = after.unwrap_or(content).trim_start();
    let is_name = |c: char| c.is_alphanumeric() || "_:.-+@!?/".contains(c);
    let length = named.find(|c| !is_name(c))?;
    let mut rest = named[length..].trim_start();
    let brackets = rest.strip_prefix('(').map(str::trim_start);
    match brackets.and_then(|rest| rest.strip_prefix(')')) {
        Some(after) => rest = after,
        None if after.is_none() => return None,
        None => {}
    }
    let name = start + line.len() - named.len();
    // The bracket can also be on the next line.
    let before = text.len() - text[start + line.len() - rest.len()..].trim_start().len();
    let close = match text[before..].chars().next()? {
        '{' => '}',
        '(' => ')',
        _ => return None,
    };
    let is_far = text[start..before].matches('\n').count() > 1;
    if length == 0 || is_far {
        return None;
    }
    let end = lines(&text[before..]).find_map(|(at, line)| {
        let here = line.trim_end();
        // On one line, or in the column where the function starts.
        let is_first = at == 0 && here.len() > 1 && here.ends_with(close);
        let is_last = at > 0
            && here.strip_prefix(indent).is_some_and(|rest| {
                let after = rest.strip_prefix(close);
                after.is_some_and(|after| !after.starts_with(is_name))
            });
        (is_first || is_last).then_some(if is_first {
            before + here.len()
        } else {
            before + at + indent.len() + 1
        })
    })?;
    Some(Function {
        name: name..name + length,
        range: start + indent.len()..end,
        body: before,
    })
}

/// The word that ends the text after `<<`.
fn heredoc(line: &str) -> Option<&str> {
    let (before, after) = line.split_once("<<")?;
    if after.starts_with('<') || before.trim_start().starts_with('#') {
        return None;
    }
    let after = after.trim_start_matches(['-', '~', ' ']);
    let after = after.trim_start_matches(['\'', '"', '\\']);
    let end = after.find(|c: char| !c.is_alphanumeric() && c != '_')?;
    let mark = &after[..end];
    (!mark.is_empty() && !mark.starts_with(|c: char| c.is_ascii_digit())).then_some(mark)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn functions_are_found_by_the_way_they_are_written() {
        let text = "a() { echo; }\n\
            function b {\n  c() {\n    if x; then { y }; fi\n  }\n}\n\
            cat <<'EOF' > f\nd() {\n}\nEOF\n\
            e:f ()\n(\n  x <<< word\n)\n\
            echo (g)\nh() echo\nfunction i { echo }\n";
        let found = functions(text);
        let shown = found.iter().map(|function| {
            let lines = text[function.range.clone()].matches('\n').count() + 1;
            (&text[function.name.clone()], lines)
        });
        let expected = [("a", 1), ("b", 5), ("c", 3), ("e:f", 4), ("i", 1)];
        assert_eq!(shown.collect::<Vec<_>>(), expected);
    }
}
