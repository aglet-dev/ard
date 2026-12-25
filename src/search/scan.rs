//! Finds the matching lines of one file, with their context.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use regex::Regex;

use crate::encoding::{self, TextEncoding};

/// Files up to this size are searched in one piece. Larger ones are streamed,
/// so memory grows with their longest line only.
const WHOLE_FILE_BYTES: usize = 1024 * 1024;
/// Text that is searched at once, extended to the next line break. A pattern
/// may look at the whole block again for every match, so it must not be large.
const BLOCK_BYTES: usize = 64 * 1024;

/// What to look for, and how much of it to keep.
#[derive(Debug, Clone)]
pub struct Needle {
    pub(super) regex: Regex,
    /// The pattern can tell the start or end of the text from that of a line,
    /// so each line has to be searched as a text of its own.
    pub(super) line_by_line: bool,
    /// Lines kept before a match.
    pub before: usize,
    /// Lines kept after a match.
    pub after: usize,
    /// A line matches if the pattern does not.
    pub invert: bool,
    /// A file counts as one match if no line of it matches, and otherwise not.
    pub lacking: bool,
    /// Keep each match in a line by itself, up to so many characters of a line.
    pub pieces: Option<usize>,
    /// Matches in a file after which the others are only counted.
    pub max_kept: usize,
    /// Characters that can be shown of a line at most.
    pub max_chars: usize,
}

/// A matching line, or one near it. Only the part that can be shown is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub n: usize,
    /// `None` for a line of context.
    pub hit: Option<Hit>,
    /// Characters before `text`.
    pub skipped: usize,
    pub text: String,
    /// Characters after `text`.
    pub dropped: usize,
    /// The matches that are not empty, if they are wanted by themselves.
    pub pieces: Vec<Piece>,
}

/// One match in a line. Only the part that can be shown is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    /// Characters before it in the line.
    pub start: usize,
    pub text: String,
    /// Characters of the match after `text`.
    pub dropped: usize,
}

/// The first match in a line, in characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit {
    pub start: usize,
    pub length: usize,
}

impl Line {
    pub fn context(n: usize, text: &str) -> Self {
        Self {
            n,
            hit: None,
            skipped: 0,
            text: text.to_owned(),
            dropped: 0,
            pieces: Vec::new(),
        }
    }
}

impl Hit {
    /// Where to start showing a line of `total` characters if `room` of them
    /// can be shown: at its start if that shows the match, or a little before
    /// the match.
    pub fn window(&self, total: usize, room: usize) -> usize {
        let end = self.start + self.length;
        if total <= room || end <= room {
            0
        } else if self.length <= room {
            let lead = (room - self.length) / 3;
            (self.start - lead).min(total - room)
        } else if self.start <= room / 2 {
            0
        } else {
            self.start
        }
    }
}

#[derive(Debug)]
pub enum Scanned {
    Binary,
    Text {
        encoding: TextEncoding,
        /// The lines in order, each once, even where contexts overlap.
        lines: Vec<Line>,
        /// Matching lines in the file, which may be more than were kept.
        matches: usize,
    },
}

impl Needle {
    /// Keeps every match as a whole, and no context. `pattern` is a valid
    /// regular expression, with `^` and `$` matching at line breaks.
    pub fn new(regex: Regex, pattern: &str) -> Self {
        // \A, \z and a group that turns multi-line mode off. A false alarm
        // only costs time.
        let flags_off = pattern.split("(?").skip(1).any(|group| {
            let flags = group.trim_start_matches(|c: char| c.is_ascii_alphabetic());
            flags.starts_with('-')
        });
        Self {
            regex,
            line_by_line: flags_off || pattern.contains(r"\A") || pattern.contains(r"\z"),
            before: 0,
            after: 0,
            invert: false,
            lacking: false,
            pieces: None,
            max_kept: usize::MAX,
            max_chars: usize::MAX,
        }
    }

    pub fn max_kept(&self) -> usize {
        self.max_kept
    }

    /// The same search, but it only counts.
    pub fn counting(&self) -> Self {
        Self {
            max_kept: 0,
            ..self.clone()
        }
    }

    /// Searches one file. `buffer` is reused between files.
    pub fn scan(&self, path: &Path, buffer: &mut Vec<u8>) -> io::Result<Scanned> {
        let mut scanned = self.scan_file(path, buffer)?;
        if let Scanned::Text { matches, .. } = &mut scanned {
            *matches = self.count(*matches);
        }
        Ok(scanned)
    }

    /// What a file with so many matching lines counts for.
    pub(super) fn count(&self, matches: usize) -> usize {
        if self.lacking {
            usize::from(matches == 0)
        } else {
            matches
        }
    }

    fn scan_file(&self, path: &Path, buffer: &mut Vec<u8>) -> io::Result<Scanned> {
        let mut file = File::open(path)?;
        buffer.clear();
        let limit = WHOLE_FILE_BYTES as u64 + 1;
        Read::by_ref(&mut file).take(limit).read_to_end(buffer)?;
        let Some(encoding) = encoding::sniff_bytes(buffer) else {
            return Ok(Scanned::Binary);
        };
        if encoding.is_utf8()
            && buffer.len() <= WHOLE_FILE_BYTES
            && let Ok(text) = std::str::from_utf8(buffer)
        {
            let mut scanner = Scanner::new(self);
            let mut rest = text.strip_prefix('\u{FEFF}').unwrap_or(text);
            while !rest.is_empty() {
                let (block, after) = rest.split_at(first_block(rest));
                scanner.block(block);
                rest = after;
            }
            return Ok(scanner.finish(encoding));
        }
        self.scan_stream(&mut file, encoding)
    }

    fn scan_stream(&self, file: &mut File, encoding: TextEncoding) -> io::Result<Scanned> {
        if let Some(scanner) = self.scan_as(file, encoding)? {
            return Ok(scanner.finish(encoding));
        }
        let encoding = encoding::identify(file)?;
        let scanner = self.scan_as(file, encoding)?;
        Ok(scanner
            .unwrap_or_else(|| Scanner::new(self))
            .finish(encoding))
    }

    /// Returns `None` if the text is not in this encoding.
    fn scan_as(&self, file: &mut File, encoding: TextEncoding) -> io::Result<Option<Scanner<'_>>> {
        let mut scanner = Scanner::new(self);
        let mut pending = String::new();
        let decoded = encoding::decode(file, encoding, |piece| {
            pending += piece;
            // Looking only at the new piece keeps a huge line cheap.
            let is_block = pending.len() >= BLOCK_BYTES && piece.contains('\n');
            if is_block && let Some(end) = pending.rfind('\n') {
                scanner.block(&pending[..=end]);
                pending.drain(..=end);
            }
        })?;
        scanner.block(&pending);
        Ok(decoded.map(|_| scanner))
    }
}

/// Length of the first block of a text.
fn first_block(text: &str) -> usize {
    let bytes = text.as_bytes();
    let rest = bytes.get(BLOCK_BYTES..).unwrap_or_default();
    let end = rest.iter().position(|byte| *byte == b'\n');
    end.map_or(text.len(), |index| BLOCK_BYTES + index + 1)
}

/// Takes in a text in blocks that end at line breaks.
pub(super) struct Scanner<'a> {
    needle: &'a Needle,
    /// Number of the first line that was not looked at yet.
    n: usize,
    lines: Vec<Line>,
    matches: usize,
    /// Lines of context still to be kept after the last match.
    after: usize,
    /// The last lines that were not kept, for the context of the next match.
    before: VecDeque<Line>,
}

impl<'a> Scanner<'a> {
    pub(super) fn new(needle: &'a Needle) -> Self {
        Self {
            needle,
            n: 1,
            lines: Vec::new(),
            matches: 0,
            after: 0,
            before: VecDeque::new(),
        }
    }

    fn finish(self, encoding: TextEncoding) -> Scanned {
        Scanned::Text {
            encoding,
            lines: self.lines,
            matches: self.matches,
        }
    }

    /// Nothing more is kept, so lines need no numbers any more.
    fn only_counts(&self) -> bool {
        self.matches >= self.needle.max_kept
    }

    pub(super) fn matches(&self) -> usize {
        self.matches
    }

    /// The lines that were kept, and the number of those that match.
    pub(super) fn take(self) -> (Vec<Line>, usize) {
        (self.lines, self.matches)
    }

    pub(super) fn block(&mut self, text: &str) {
        if text.contains('\r') {
            // Only the \r that belongs to a line break is dropped.
            self.search(&text.replace("\r\n", "\n"));
        } else {
            self.search(text);
        }
    }

    fn search(&mut self, text: &str) {
        let mut line_by_line = self.needle.line_by_line;
        let mut at = 0;
        while at < text.len() {
            let Some((line, found)) = self.next_match(text, at, &mut line_by_line) else {
                if !self.only_counts() {
                    self.pass_over(&text[at..]);
                }
                return;
            };
            if !self.only_counts() {
                self.pass_over(&text[at..line.start]);
                let content = &text[line.clone()];
                let hit = Hit {
                    start: content[..found.start].chars().count(),
                    length: content[found].chars().count(),
                };
                self.lines.extend(self.before.drain(..));
                self.keep(content, Some(hit));
                self.after = self.needle.after;
            }
            self.matches += 1;
            at = line.end + 1;
        }
    }

    /// The first matching line that starts at or after `at`, itself the start
    /// of a line, and the match within that line.
    ///
    /// Searching all lines at once is much faster than one by one, and finds
    /// the same: at a line break, `^`, `$` and `\b` match as they do at the end
    /// of a text. Only a match that runs across a line break says nothing about
    /// its first line. The rest of the text is then searched line by line,
    /// since such matches may be long and many.
    fn next_match(
        &self,
        text: &str,
        at: usize,
        line_by_line: &mut bool,
    ) -> Option<(std::ops::Range<usize>, std::ops::Range<usize>)> {
        let regex = &self.needle.regex;
        let end_of_line = |from: usize| text[from..].find('\n').map_or(text.len(), |i| from + i);
        let mut start = at;
        if self.needle.invert {
            while start < text.len() {
                let end = end_of_line(start);
                if !regex.is_match(&text[start..end]) {
                    return Some((start..end, 0..0));
                }
                start = end + 1;
            }
            return None;
        }
        if !*line_by_line {
            let found = regex.find_at(text, at)?;
            // Nothing follows the last line break, not even an empty line.
            if found.start() == text.len() && (text.is_empty() || text.ends_with('\n')) {
                return None;
            }
            let previous = text[at..found.start()].rfind('\n');
            start = previous.map_or(at, |index| at + index + 1);
            let end = end_of_line(found.start());
            if found.end() <= end {
                return Some((start..end, found.start() - start..found.end() - start));
            }
            *line_by_line = true;
        }
        while start < text.len() {
            let end = end_of_line(start);
            if let Some(found) = regex.find(&text[start..end]) {
                return Some((start..end, found.range()));
            }
            start = end + 1;
        }
        None
    }

    /// Takes in whole lines without a match, some of which may be context.
    fn pass_over(&mut self, mut text: &str) {
        while self.after > 0 && !text.is_empty() {
            let (line, rest) = text.split_once('\n').unwrap_or((text, ""));
            self.keep(line, None);
            self.after -= 1;
            text = rest;
        }
        if text.is_empty() {
            return;
        }
        let body = text.strip_suffix('\n').unwrap_or(text);
        self.n += body.bytes().filter(|byte| *byte == b'\n').count() + 1;
        let context = self.needle.before;
        let last: Vec<&str> = body.rsplit('\n').take(context).collect();
        for (index, line) in last.iter().enumerate().rev() {
            if self.before.len() == context {
                self.before.pop_front();
            }
            let line = self.cut(self.n - 1 - index, line, None);
            self.before.push_back(line);
        }
    }

    fn keep(&mut self, line: &str, hit: Option<Hit>) {
        let mut kept = self.cut(self.n, line, hit);
        if let Some(room) = self.needle.pieces {
            kept.pieces = self.pieces(line, room);
        }
        self.lines.push(kept);
        self.n += 1;
    }

    /// The matches in a line, up to a little more than `room` characters.
    fn pieces(&self, line: &str, mut room: usize) -> Vec<Piece> {
        let mut pieces = Vec::new();
        let (mut at, mut chars) = (0, 0);
        for found in self.needle.regex.find_iter(line) {
            if found.is_empty() {
                continue;
            }
            chars += line[at..found.start()].chars().count();
            let length = found.as_str().chars().count();
            let text: String = found.as_str().chars().take(self.needle.max_chars).collect();
            pieces.push(Piece {
                start: chars,
                dropped: length - text.chars().count(),
                text,
            });
            (at, chars) = (found.end(), chars + length);
            // Even a match of one character takes a line of its own.
            let shown = length.min(self.needle.max_chars);
            room = room.saturating_sub(shown + 1);
            if room == 0 {
                break;
            }
        }
        pieces
    }

    fn cut(&self, n: usize, line: &str, hit: Option<Hit>) -> Line {
        let room = self.needle.max_chars;
        let total = line.chars().count();
        let skipped = hit.map_or(0, |hit| hit.window(total, room));
        // Less room may be left in the end, which moves the start on by up to
        // `room` characters.
        let kept = room.saturating_mul(2);
        let text: String = line.chars().skip(skipped).take(kept).collect();
        let dropped = total - skipped - text.chars().count();
        Line {
            n,
            hit,
            skipped,
            text,
            dropped,
            pieces: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use regex::RegexBuilder;

    fn needle(pattern: &str, before: usize, after: usize) -> Needle {
        let regex = RegexBuilder::new(pattern).multi_line(true).build().unwrap();
        Needle {
            before,
            after,
            max_chars: 300,
            ..Needle::new(regex, pattern)
        }
    }

    fn scan(needle: &Needle, blocks: &[&str]) -> Vec<Line> {
        let mut scanner = Scanner::new(needle);
        for block in blocks {
            scanner.block(block);
        }
        scanner.lines
    }

    /// The definition that the fast search has to agree with.
    fn expected(needle: &Needle, text: &str) -> Vec<(usize, bool)> {
        let mut lines: Vec<&str> = text.split('\n').collect();
        if lines.last() == Some(&"") {
            lines.pop();
        }
        let matches: Vec<bool> = lines
            .iter()
            .map(|line| line.strip_suffix('\r').unwrap_or(line))
            .map(|line| needle.regex.is_match(line) != needle.invert)
            .collect();
        (0..lines.len())
            .filter(|index| {
                let near = index.saturating_sub(needle.after)..=index + needle.before;
                near.into_iter().any(|i| matches.get(i) == Some(&true))
            })
            .map(|index| (index + 1, matches[index]))
            .collect()
    }

    #[test]
    fn a_line_matches_as_it_would_on_its_own() {
        let texts = [
            "",
            "\n",
            "\n\n",
            "a",
            "a\n",
            "a b\nb a\n\nab\n b\na",
            "a\r\nb\r\n\r\nab\r\n",
            "x\na\nx\nb\nx\nx\nab\nx\nx\nx\n",
            "aé漢\n漢\nb漢a\n",
            "a\n\n\nb\na b",
        ];
        let patterns = [
            "a",
            "b",
            "^a",
            "a$",
            "^$",
            "",
            "x*",
            "$",
            r"a\s+b",
            r"\s",
            r"\s*$",
            r"[^a]",
            r"[^a]+",
            r"[^x]*b",
            r"(?s)a.*b",
            r"\bb\b",
            r"\Bb",
            r"\Aa",
            r"a\z",
            r"(?-m)^a",
            r"(?i-m:^B)",
            "a\nb",
            "漢$",
            "a.b|^b",
        ];
        for pattern in patterns {
            for case in 0..32 {
                let (before, after, invert) = (case % 4, case / 4 % 4, case >= 16);
                let needle = Needle {
                    invert,
                    ..needle(pattern, before, after)
                };
                for text in texts {
                    let wanted = expected(&needle, text);
                    let counting = needle.counting();
                    let found = |blocks: &[&str]| -> Vec<_> {
                        let mut counter = Scanner::new(&counting);
                        blocks.iter().for_each(|block| counter.block(block));
                        let count = wanted.iter().filter(|(_, is_match)| *is_match).count();
                        assert_eq!(counter.matches, count, "{pattern:?} {blocks:?}");
                        let lines = scan(&needle, blocks).into_iter();
                        lines.map(|line| (line.n, line.hit.is_some())).collect()
                    };
                    assert_eq!(found(&[text]), wanted, "{pattern:?} {case} {text:?}");
                    for (index, _) in text.match_indices('\n') {
                        let (first, second) = text.split_at(index + 1);
                        assert_eq!(found(&[first, second]), wanted, "{pattern:?} {text:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_match_is_always_inside_the_window() {
        for room in [1, 2, 3, 10, 300] {
            for total in [0, 1, 5, 299, 300, 301, 5000] {
                for start in [0, 1, 4, 150, 290, 299, 300, 4990, 4999] {
                    for length in [0, 1, 5, 200, 300, 301, 4000] {
                        if start + length > total {
                            continue;
                        }
                        let from = Hit { start, length }.window(total, room);
                        let case = format!("{room} {total} {start} {length}: {from}");
                        assert!(from <= start && from + room >= start, "{case}");
                        assert!(length == 0 || from + room > start, "{case}");
                        if length <= room {
                            assert!(from + room >= start + length, "{case}");
                        }
                        assert!(from == 0 || from + room <= total, "{case}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_long_line_keeps_the_part_around_the_match() {
        let text = format!("{}漢needle{}\n", "é".repeat(5000), "y".repeat(5000));
        let lines = scan(&needle("needle", 0, 0), &[&text]);
        let line = &lines[0];
        assert_eq!(line.hit.unwrap().start, 5001);
        assert_eq!(
            line.skipped + line.text.chars().count() + line.dropped,
            10_007
        );
        assert!(line.text.contains("漢needle"));
        assert_eq!(line.text.chars().count(), 600);
    }

    #[test]
    fn matches_above_the_limit_are_only_counted() {
        let mut needle = needle("a", 1, 1);
        for (max_kept, kept) in [(2, &[1, 2, 3][..]), (0, &[])] {
            needle.max_kept = max_kept;
            let mut scanner = Scanner::new(&needle);
            scanner.block("a\nb\na\nb\na\n");
            scanner.block("a\nb\na");
            let numbers: Vec<usize> = scanner.lines.iter().map(|line| line.n).collect();
            assert_eq!(numbers, kept);
            assert_eq!(scanner.matches, 5);
        }
    }
}
