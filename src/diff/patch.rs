//! Reads the patches that `git diff` and `jj diff --git` print.

use std::ops::Range;
use std::path::PathBuf;

use super::vcs::path_from_bytes;
use crate::encoding;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Context,
    Removed,
    Added,
}

/// One line of a patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub op: Op,
    /// Number of the line in the old file. For an added line, that of the old
    /// line it stands before.
    pub old: usize,
    /// The same in the new file.
    pub new: usize,
    /// Where the text is: in the old side for a removed line, else in the new.
    index: usize,
    /// The file ends here, without a line break.
    pub is_unterminated: bool,
    /// Does not follow the row before it in the file.
    pub starts_hunk: bool,
}

/// The lines of one version of a file, as far as the patch holds them.
#[derive(Debug, Default)]
pub struct Side {
    bytes: Vec<u8>,
    pub text: String,
    lines: Vec<Range<usize>>,
    pub encoding: Option<encoding::TextEncoding>,
    /// Malformed byte sequences, each read as U+FFFD.
    pub replacements: usize,
}

impl Side {
    fn push(&mut self, line: &[u8]) -> usize {
        self.bytes.extend_from_slice(line);
        self.bytes.push(b'\n');
        self.lines.push(0..0);
        self.lines.len() - 1
    }

    /// Turns the bytes into text. All of them together tell the encoding
    /// better than single lines would.
    fn decode(&mut self) {
        let count = self.lines.len();
        let bytes = std::mem::take(&mut self.bytes);
        self.text = match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(error) => {
                let bytes = error.into_bytes();
                match encoding::decode_bytes(&bytes) {
                    Some((text, encoding, replacements)) => {
                        self.encoding = Some(encoding);
                        self.replacements = replacements;
                        text
                    }
                    None => String::from_utf8_lossy(&bytes).into_owned(),
                }
            }
        };
        if self.text.starts_with('\u{FEFF}') {
            self.text.drain(..'\u{FEFF}'.len_utf8());
        }
        let mut start = 0;
        self.lines.clear();
        for (end, _) in self.text.match_indices('\n') {
            self.lines.push(start..end);
            start = end + 1;
        }
        // No encoding that is guessed hides a line break in a character, but
        // a row must never lack its line.
        self.lines.resize(count.max(self.lines.len()), 0..0);
    }

    /// The text of a row, with the `\r` that may end it.
    fn line(&self, index: usize) -> &str {
        &self.text[self.lines[index].clone()]
    }
}

/// The patch of one file.
#[derive(Debug, Default)]
pub struct FilePatch {
    pub old_path: PathBuf,
    pub path: PathBuf,
    pub is_new: bool,
    pub is_deleted: bool,
    pub is_copy: bool,
    /// `0` where the patch does not say.
    pub old_mode: u32,
    pub new_mode: u32,
    pub is_binary: bool,
    pub rows: Vec<Row>,
    pub old: Side,
    pub new: Side,
    /// Where the next row stands in the old and the new file.
    at: (usize, usize),
}

impl FilePatch {
    /// The text of a row, as it is in the file.
    pub fn raw_line(&self, row: &Row) -> &str {
        match row.op {
            Op::Removed => self.old.line(row.index),
            Op::Context | Op::Added => self.new.line(row.index),
        }
    }

    pub fn count(&self, op: Op) -> usize {
        self.rows.iter().filter(|row| row.op == op).count()
    }

    /// Adds a line. Context belongs to both versions of the file.
    pub fn push(&mut self, op: Op, line: &[u8], starts_hunk: bool) {
        let (old, new) = self.at;
        let mut index = 0;
        if op != Op::Added {
            index = self.old.push(line);
            self.at.0 += 1;
        }
        if op != Op::Removed {
            index = self.new.push(line);
            self.at.1 += 1;
        }
        self.rows.push(Row {
            op,
            old,
            new,
            index,
            is_unterminated: false,
            starts_hunk,
        });
    }

    /// A file of which every line is new.
    pub fn all_new(path: PathBuf, content: &[u8]) -> Self {
        let mut patch = Self {
            old_path: path.clone(),
            path,
            is_new: true,
            at: (1, 1),
            ..Self::default()
        };
        let is_terminated = content.ends_with(b"\n");
        let lines = content.strip_suffix(b"\n").unwrap_or(content);
        if !content.is_empty() {
            for (index, line) in lines.split(|byte| *byte == b'\n').enumerate() {
                patch.push(Op::Added, line, index == 0);
            }
        }
        if let Some(last) = patch.rows.last_mut() {
            last.is_unterminated = !is_terminated;
        }
        patch.finish();
        patch
    }

    /// Of lines that were compared by `ard` itself. The numbers are those of the
    /// first line in the old and in the new file.
    pub(crate) fn of_lines<'a>(
        lines: impl Iterator<Item = (Op, &'a str)>,
        old_start: usize,
        new_start: usize,
    ) -> Self {
        let mut patch = Self {
            at: (old_start, new_start),
            ..Self::default()
        };
        for (index, (op, line)) in lines.enumerate() {
            patch.push(op, line.as_bytes(), index == 0);
        }
        patch.finish();
        patch
    }

    /// Git prints a change of the file type as a deletion and a new file.
    fn absorb(&mut self, other: Self) {
        self.is_new = false;
        self.is_deleted = false;
        self.new_mode = other.new_mode;
        self.is_binary |= other.is_binary;
        self.rows.extend(other.rows);
        self.new = other.new;
    }

    fn finish(&mut self) {
        self.old.decode();
        self.new.decode();
    }
}

/// Splits the output into files. Git writes special characters in paths as
/// escapes, jj does not.
pub fn parse(output: &[u8], is_quoted: bool) -> Vec<FilePatch> {
    let mut files: Vec<FilePatch> = Vec::new();
    let path = |bytes: &[u8]| read_path(bytes, is_quoted);
    let mut lines = output.split(|byte| *byte == b'\n').peekable();
    while let Some(line) = lines.next() {
        if let Some(names) = line.strip_prefix(b"diff --git ") {
            let name = same_name(names, is_quoted);
            files.push(FilePatch {
                old_path: name.clone(),
                path: name,
                ..FilePatch::default()
            });
            continue;
        }
        let Some(file) = files.last_mut() else {
            continue;
        };
        if let Some(header) = line.strip_prefix(b"@@ -") {
            let Some((old, new)) = hunk_header(header) else {
                continue;
            };
            // An empty side is given by the line before it.
            let first = |(start, count): (usize, usize)| start + usize::from(count == 0);
            file.at = (first(old), first(new));
            let (mut old_left, mut new_left) = (old.1, new.1);
            let mut starts_hunk = true;
            while old_left > 0 || new_left > 0 {
                let Some(line) = lines.next() else { break };
                let (op, text) = match line.split_first() {
                    Some((b'-', text)) => (Op::Removed, text),
                    Some((b'+', text)) => (Op::Added, text),
                    Some((b'\\', _)) => {
                        mark_unterminated(file);
                        continue;
                    }
                    Some((_, text)) => (Op::Context, text),
                    None => (Op::Context, line),
                };
                old_left = old_left.saturating_sub(usize::from(op != Op::Added));
                new_left = new_left.saturating_sub(usize::from(op != Op::Removed));
                file.push(op, text, starts_hunk);
                starts_hunk = false;
            }
            if lines.peek().is_some_and(|line| line.starts_with(b"\\")) {
                mark_unterminated(file);
            }
            continue;
        }
        let mode = |bytes: &[u8]| u32::from_str_radix(&String::from_utf8_lossy(bytes), 8);
        if let Some(rest) = line.strip_prefix(b"old mode ") {
            file.old_mode = mode(rest).unwrap_or_default();
        } else if let Some(rest) = line.strip_prefix(b"new mode ") {
            file.new_mode = mode(rest).unwrap_or_default();
        } else if let Some(rest) = line.strip_prefix(b"new file mode ") {
            file.is_new = true;
            file.new_mode = mode(rest).unwrap_or_default();
        } else if let Some(rest) = line.strip_prefix(b"deleted file mode ") {
            file.is_deleted = true;
            file.old_mode = mode(rest).unwrap_or_default();
        } else if let Some(rest) = line.strip_prefix(b"rename from ") {
            file.old_path = path(rest);
        } else if let Some(rest) = line.strip_prefix(b"rename to ") {
            file.path = path(rest);
        } else if let Some(rest) = line.strip_prefix(b"copy from ") {
            file.is_copy = true;
            file.old_path = path(rest);
        } else if let Some(rest) = line.strip_prefix(b"copy to ") {
            file.path = path(rest);
        } else if let Some(rest) = line.strip_prefix(b"index ") {
            // `index 1c99002b20..742bd57d32 100644`: the mode of both.
            if let Some(space) = rest.iter().position(|byte| *byte == b' ') {
                file.old_mode = mode(&rest[space + 1..]).unwrap_or_default();
                file.new_mode = file.old_mode;
            }
        } else if line.starts_with(b"Binary files ") {
            file.is_binary = true;
        }
    }
    let mut merged: Vec<FilePatch> = Vec::new();
    for mut file in files {
        file.finish();
        match merged.last_mut() {
            Some(last) if last.is_deleted && file.is_new && last.path == file.path => {
                last.absorb(file);
            }
            _ => merged.push(file),
        }
    }
    merged
}

fn mark_unterminated(file: &mut FilePatch) {
    if let Some(row) = file.rows.last_mut() {
        row.is_unterminated = true;
    }
}

/// `1,2 +3,4 @@ ...`, where `,1` may be left out.
fn hunk_header(header: &[u8]) -> Option<((usize, usize), (usize, usize))> {
    let header = String::from_utf8_lossy(header);
    let (old, rest) = header.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let range = |text: &str| {
        let (start, count) = text.split_once(',').unwrap_or((text, "1"));
        Some((start.parse().ok()?, count.parse().ok()?))
    };
    Some((range(old)?, range(new)?))
}

/// The name in `a/NAME b/NAME`. If the names differ, later lines give them.
fn same_name(names: &[u8], is_quoted: bool) -> PathBuf {
    // Both halves have the same length, with one space between them.
    let half = &names[names.len() / 2 + 1..];
    let half = if is_quoted {
        unquote(half)
    } else {
        half.to_vec()
    };
    path_from_bytes(half.strip_prefix(b"b/").unwrap_or(&half))
}

fn read_path(bytes: &[u8], is_quoted: bool) -> PathBuf {
    if is_quoted {
        path_from_bytes(&unquote(bytes))
    } else {
        path_from_bytes(bytes)
    }
}

/// Undoes the C-style quotes of Git. Returns other text as it is.
pub fn unquote(text: &[u8]) -> Vec<u8> {
    let inner = text.strip_prefix(b"\"");
    let Some(inner) = inner.and_then(|inner| inner.strip_suffix(b"\"")) else {
        return text.to_vec();
    };
    let mut out = Vec::new();
    let mut bytes = inner.iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        match bytes.next() {
            Some(digit @ b'0'..=b'7') => {
                let mut value = u32::from(digit - b'0');
                for _ in 0..2 {
                    if let Some(digit) = bytes.next_if(|byte| (b'0'..=b'7').contains(byte)) {
                        value = value * 8 + u32::from(digit - b'0');
                    }
                }
                out.push(value as u8);
            }
            Some(b'a') => out.push(7),
            Some(b'b') => out.push(8),
            Some(b't') => out.push(b'\t'),
            Some(b'n') => out.push(b'\n'),
            Some(b'v') => out.push(11),
            Some(b'f') => out.push(12),
            Some(b'r') => out.push(b'\r'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// Operation, old and new number, and text of every row.
    fn rows(file: &FilePatch) -> Vec<(Op, usize, usize, &str)> {
        file.rows
            .iter()
            .map(|row| (row.op, row.old, row.new, file.raw_line(row)))
            .collect()
    }

    #[test]
    fn rows_are_numbered_in_both_versions() {
        let patch = "\
diff --git a/a.rs b/a.rs
index 052e464..39149d7 100644
--- a/a.rs
+++ b/a.rs
@@ -3,3 +3,4 @@ fn x
 three

-- a/five
++ b/five
+six
@@ -20 +21,0 @@
-twenty
\\ No newline at end of file
";
        let files = parse(patch.as_bytes(), true);
        assert_eq!(files.len(), 1);
        let file = &files[0];
        assert_eq!(
            rows(file),
            [
                (Op::Context, 3, 3, "three"),
                (Op::Context, 4, 4, ""),
                (Op::Removed, 5, 5, "- a/five"),
                (Op::Added, 6, 5, "+ b/five"),
                (Op::Added, 6, 6, "six"),
                (Op::Removed, 20, 22, "twenty"),
            ]
        );
        let starts: Vec<bool> = file.rows.iter().map(|row| row.starts_hunk).collect();
        assert_eq!(starts, [true, false, false, false, false, true]);
        assert!(file.rows[5].is_unterminated);
        assert_eq!((file.old_mode, file.new_mode), (0o100644, 0o100644));
    }

    #[test]
    fn names_come_from_the_line_that_has_them_whole() {
        let patch = b"\
diff --git a/a b/c d.txt b/a b/c d.txt
old mode 100644
new mode 100755
diff --git a/old name b/new name
similarity index 100%
rename from old name
rename to new name
diff --git \"a/tab\\t\\346\\226\\260\" \"b/tab\\t\\346\\226\\260\"
new file mode 100644
Binary files /dev/null and \"b/tab\\t\\346\\226\\260\" differ
";
        let files = parse(patch, true);
        let names: Vec<_> = files
            .iter()
            .map(|file| (file.old_path.as_path(), file.path.as_path()))
            .collect();
        let (mode, tab) = (Path::new("a b/c d.txt"), Path::new("tab\t新"));
        assert_eq!(
            names,
            [
                (mode, mode),
                (Path::new("old name"), Path::new("new name")),
                (tab, tab)
            ]
        );
        assert_eq!((files[0].old_mode, files[0].new_mode), (0o100644, 0o100755));
        assert!(files[2].is_new && files[2].is_binary);
    }

    #[test]
    fn a_changed_file_type_is_one_change() {
        let patch = "\
diff --git a/f b/f
deleted file mode 100644
--- a/f
+++ /dev/null
@@ -1 +0,0 @@
-x
diff --git a/f b/f
new file mode 120000
--- /dev/null
+++ b/f
@@ -0,0 +1 @@
+c.txt
\\ No newline at end of file
";
        let files = parse(patch.as_bytes(), true);
        assert_eq!(files.len(), 1);
        assert_eq!((files[0].old_mode, files[0].new_mode), (0o100644, 0o120000));
        assert_eq!(
            rows(&files[0]),
            [(Op::Removed, 1, 1, "x"), (Op::Added, 1, 1, "c.txt")]
        );
    }

    #[test]
    fn new_content_keeps_its_last_line() {
        let count = |content: &[u8]| FilePatch::all_new("f".into(), content).rows.len();
        assert_eq!(count(b""), 0);
        assert_eq!(count(b"\n"), 1);
        assert_eq!(count(b"a\n\n"), 2);
        let file = FilePatch::all_new("f".into(), b"a\nb");
        assert_eq!(
            rows(&file),
            [(Op::Added, 1, 1, "a"), (Op::Added, 1, 2, "b")]
        );
        assert!(!file.rows[0].is_unterminated && file.rows[1].is_unterminated);
    }

    #[test]
    fn each_version_is_decoded_as_a_whole() {
        let (old, _, _) = encoding_rs::SHIFT_JIS.encode("設定を読み込みます。\n");
        let mut patch = b"diff --git a/f b/f\n@@ -1 +1 @@\n-".to_vec();
        patch.extend_from_slice(&old);
        patch.extend_from_slice("+設定を読む\n".as_bytes());
        let files = parse(&patch, true);
        assert_eq!(
            rows(&files[0]),
            [
                (Op::Removed, 1, 1, "設定を読み込みます。"),
                (Op::Added, 2, 1, "設定を読む")
            ]
        );
        assert_eq!(files[0].old.encoding.unwrap().name(), "shift_jis");
        assert!(files[0].new.encoding.is_none());
    }
}
