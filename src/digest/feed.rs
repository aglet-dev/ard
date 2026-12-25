//! Turns the bytes of a log into the lines that a terminal would show.

use std::borrow::Cow;

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::Encoding;

use super::recognise::{self, Rank};

/// Of a longer line, the rest is only counted.
pub const MAX_LINE_BYTES: usize = 64 * 1024;

/// Stands where a carriage return went back over an error.
const OVERWRITTEN: &str = " ␍ ";

/// Same rule as for files: text that is mostly valid is damaged UTF-8.
const UTF8_BYTES_PER_ERROR: usize = 3;

/// One line, without colours and without text that was overwritten.
#[derive(Debug)]
pub struct Line<'a> {
    pub text: Cow<'a, str>,
    /// Characters after `MAX_LINE_BYTES`.
    pub dropped_chars: usize,
    /// Byte at which the message starts, after the names of a CI job and step.
    pub message_at: usize,
    /// Whether columns are not those of the input.
    pub is_altered: bool,
}

/// What was read, apart from the lines.
#[derive(Debug, Default)]
pub struct Totals {
    /// Texts such as `40%` that a carriage return replaced by the next one.
    pub overwritten: usize,
    /// Malformed byte sequences that were replaced by U+FFFD.
    pub replacements: usize,
    /// Encoding of lines that are not UTF-8. A guess.
    pub guessed: Option<String>,
    /// Times of GitHub Actions that were removed.
    pub times: usize,
    /// Lines that were not searched to their end.
    pub overlong_lines: usize,
}

/// Splits bytes into lines. Takes them in pieces of any size, and holds only
/// the current line.
pub struct Splitter {
    line: Vec<u8>,
    dropped_chars: usize,
    /// A carriage return is held back until it is known what follows.
    held_cr: bool,
    /// The first error in the line that was overwritten.
    kept: Option<String>,
    was_overwritten: bool,
    is_open: bool,
    decoder: LineDecoder,
    pub totals: Totals,
}

impl Splitter {
    pub fn new() -> Self {
        Self {
            line: Vec::new(),
            dropped_chars: 0,
            held_cr: false,
            kept: None,
            was_overwritten: false,
            is_open: false,
            decoder: LineDecoder::new(),
            totals: Totals::default(),
        }
    }

    pub fn push(&mut self, mut bytes: &[u8], sink: &mut impl FnMut(Line)) {
        while !bytes.is_empty() {
            let is_break = |byte: &u8| matches!(byte, b'\n' | b'\r');
            let end = bytes.iter().position(is_break).unwrap_or(bytes.len());
            if end > 0 {
                self.is_open = true;
                self.go_back();
                self.extend(&bytes[..end]);
            }
            match bytes.get(end) {
                Some(b'\n') => self.end_line(sink),
                Some(_) => {
                    self.is_open = true;
                    self.held_cr = true;
                }
                None => return,
            }
            bytes = &bytes[end + 1..];
        }
    }

    /// Passes on the last line if no line break ended it.
    pub fn finish(&mut self, sink: &mut impl FnMut(Line)) {
        if self.is_open {
            self.end_line(sink);
        }
    }

    fn extend(&mut self, bytes: &[u8]) {
        let room = MAX_LINE_BYTES - self.line.len();
        let (kept, dropped) = bytes.split_at(room.min(bytes.len()));
        self.line.extend_from_slice(kept);
        let starts_char = |byte: &&u8| (**byte as i8) >= -0x40;
        self.dropped_chars += dropped.iter().filter(starts_char).count();
    }

    /// Text follows a carriage return, so it takes the place of the text before.
    fn go_back(&mut self) {
        if !std::mem::take(&mut self.held_cr) {
            return;
        }
        let text = self.decoder.decode(&self.line, &mut self.totals);
        let (text, _) = clean(&text);
        if !text.trim().is_empty() {
            self.totals.overwritten += 1;
            self.was_overwritten = true;
            if self.kept.is_none() && recognise::judge(&text).rank == Rank::Error {
                self.kept = Some(text.into_owned());
            }
        }
        self.line.clear();
        self.dropped_chars = 0;
    }

    fn end_line(&mut self, sink: &mut impl FnMut(Line)) {
        let is_cut = self.dropped_chars > 0;
        let mut bytes = &self.line[..];
        if is_cut
            && let Err(error) = std::str::from_utf8(bytes)
            && error.error_len().is_none()
        {
            // The limit was in the middle of a character.
            bytes = &bytes[..error.valid_up_to()];
            self.dropped_chars += 1;
        }
        self.totals.overlong_lines += usize::from(is_cut);
        let text = self.decoder.decode(bytes, &mut self.totals);
        let (mut text, was_cleaned) = clean(&text);
        let kept = self.kept.take();
        let mut is_altered = was_cleaned || self.was_overwritten;
        if let Some(mut kept) = kept {
            if !text.trim().is_empty() {
                kept += OVERWRITTEN;
                kept += &text;
            }
            text = Cow::Owned(kept);
        }
        let mut message_at = 0;
        if let Some((start, end)) = recognise::actions_time(&text) {
            text = Cow::Owned([&text[..start], &text[end..]].concat());
            message_at = start;
            is_altered = true;
            self.totals.times += 1;
        }
        sink(Line {
            text,
            message_at,
            dropped_chars: self.dropped_chars,
            is_altered,
        });
        self.line.clear();
        self.dropped_chars = 0;
        self.held_cr = false;
        self.was_overwritten = false;
        self.is_open = false;
    }
}

/// Decodes line by line: on Windows, programs that write to the same pipe can
/// use different encodings.
pub struct LineDecoder {
    detector: Option<EncodingDetector>,
}

impl LineDecoder {
    pub fn new() -> Self {
        Self { detector: None }
    }

    pub fn decode<'a>(&mut self, bytes: &'a [u8], totals: &mut Totals) -> Cow<'a, str> {
        if let Ok(text) = std::str::from_utf8(bytes) {
            return Cow::Borrowed(text);
        }
        let errors = bytes
            .utf8_chunks()
            .filter(|part| !part.invalid().is_empty());
        let errors = errors.count();
        let valid = bytes.utf8_chunks().flat_map(|part| part.valid().bytes());
        let multi_byte = valid.filter(|byte| !byte.is_ascii()).count();
        if multi_byte > UTF8_BYTES_PER_ERROR * errors {
            totals.replacements += errors;
            return Cow::Owned(String::from_utf8_lossy(bytes).into_owned());
        }
        let new = || EncodingDetector::new(Iso2022JpDetection::Deny);
        let detector = self.detector.get_or_insert_with(new);
        detector.feed(bytes, false);
        let encoding: &'static Encoding = detector.guess(None, Utf8Detection::Deny);
        totals.guessed = Some(encoding.name().to_ascii_lowercase());
        encoding.decode_without_bom_handling(bytes).0
    }
}

/// Removes escape sequences, applies backspaces and replaces NUL. Also tells
/// whether there was anything to do.
pub fn clean(text: &str) -> (Cow<'_, str>, bool) {
    if !text.contains(['\u{1b}', '\u{8}', '\0']) {
        return (Cow::Borrowed(text), false);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find(['\u{1b}', '\u{8}', '\0']) {
        out += &rest[..index];
        let special = &rest[index..];
        rest = &special[1..];
        match special.as_bytes()[0] {
            0x1b => rest = &rest[escape_length(rest)..],
            0x08 => drop(out.pop()),
            _ => out.push('\u{FFFD}'),
        }
    }
    out += rest;
    (Cow::Owned(out), true)
}

/// Bytes of the escape sequence that `text` starts with, after the ESC. One
/// that does not end counts as empty, so that it hides nothing.
fn escape_length(text: &str) -> usize {
    let bytes = text.as_bytes();
    let within = |from: usize, range: std::ops::RangeInclusive<u8>| {
        let rest = bytes[from..].iter();
        from + rest.take_while(|byte| range.contains(byte)).count()
    };
    match bytes.first() {
        Some(b'[') => {
            let end = within(within(1, 0x30..=0x3f), 0x20..=0x2f);
            match bytes.get(end) {
                Some(0x40..=0x7e) => end + 1,
                // Cut off at the end of the line.
                None => end,
                Some(_) => 1,
            }
        }
        // Titles and links, up to BEL or ESC \.
        Some(b']' | b'P' | b'X' | b'^' | b'_') => {
            let bell = text.find('\u{7}').map(|index| index + 1);
            let string_end = text.find("\u{1b}\\").map(|index| index + 2);
            let end = bell.into_iter().chain(string_end).min();
            end.unwrap_or(1)
        }
        Some(0x20..=0x2f) => match bytes.get(within(0, 0x20..=0x2f)) {
            Some(0x30..=0x7e) => within(0, 0x20..=0x2f) + 1,
            _ => 0,
        },
        Some(0x30..=0x7e) => 1,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(pieces: &[&[u8]]) -> (Vec<String>, Totals) {
        let mut splitter = Splitter::new();
        let mut lines = Vec::new();
        let mut sink = |line: Line| lines.push(line.text.into_owned());
        for piece in pieces {
            splitter.push(piece, &mut sink);
        }
        splitter.finish(&mut sink);
        (lines, splitter.totals)
    }

    #[test]
    fn a_carriage_return_goes_back_to_the_start_of_the_line() {
        let cases: [(&str, &[&str], usize); 9] = [
            ("", &[], 0),
            ("a\r\nb\r\n", &["a", "b"], 0),
            ("a\r\r\nb", &["a", "b"], 0),
            ("10%\r50%\r100%\nend", &["100%", "end"], 2),
            // Nothing replaces the last text.
            ("10%\r50%\r", &["50%"], 1),
            ("50%\r\u{1b}[K\n", &[""], 1),
            ("\r50%\n\n", &["50%", ""], 0),
            ("\n\r\n", &["", ""], 0),
            // An error is worth more than the progress that follows it.
            ("1%\rerror: x\r3%\n", &["error: x ␍ 3%"], 2),
        ];
        for (text, expected, overwritten) in cases {
            let (whole, totals) = lines(&[text.as_bytes()]);
            assert_eq!(whole, expected, "{text:?}");
            assert_eq!(totals.overwritten, overwritten, "{text:?}");
            let single: Vec<&[u8]> = text.as_bytes().chunks(1).collect();
            assert_eq!(lines(&single).0, expected, "{text:?}");
        }
    }

    #[test]
    fn escape_sequences_are_removed_and_hide_nothing() {
        for (text, expected) in [
            ("\u{1b}[1m\u{1b}[31merror\u{1b}[0m: x", "error: x"),
            ("\u{1b}[38;2;1;2;3mred\u{1b}(B\u{1b}[m", "red"),
            (
                "\u{1b}]8;;https://a.example\u{1b}\\link\u{1b}]8;;\u{1b}\\!",
                "link!",
            ),
            ("\u{1b}]0;title\u{7}text", "text"),
            ("\u{1b}7a\u{1b}[2K\u{1b}[1Ab\u{1b}8", "ab"),
            ("|\u{8}/\u{8}-\u{8}done", "done"),
            ("\u{8}a\0b", "a\u{FFFD}b"),
            // Sequences without an end
            ("\u{1b}]0;error: x", "0;error: x"),
            ("a\u{1b}[31", "a"),
            ("a\u{1b}[31é", "a31é"),
            ("a\u{1b}", "a"),
            ("a\u{1b}é", "aé"),
        ] {
            assert_eq!(clean(text), (expected.into(), true), "{text:?}");
        }
        assert_eq!(clean("plain\ttext"), ("plain\ttext".into(), false));
    }

    #[test]
    fn each_line_is_decoded_by_itself() {
        let (gbk, _, _) = encoding_rs::GBK.encode("错误:无法打开文件,请检查路径是否正确");
        let bytes = [&gbk[..], "\n错误: UTF-8\n".as_bytes()].concat();
        let (text, totals) = lines(&[&bytes]);
        assert_eq!(
            text,
            ["错误:无法打开文件,请检查路径是否正确", "错误: UTF-8"]
        );
        assert_eq!(totals.guessed.as_deref(), Some("gbk"));

        let (text, totals) = lines(&["读取数据".as_bytes(), b"\xff\n"]);
        assert_eq!(text, ["读取数据\u{FFFD}"]);
        assert_eq!((totals.replacements, totals.guessed), (1, None));
    }

    #[test]
    fn only_the_start_of_a_huge_line_is_held() {
        let mut splitter = Splitter::new();
        let mut seen = None;
        let mut sink = |line: Line| {
            seen = Some((line.text.chars().count(), line.dropped_chars));
        };
        let piece = "漢".repeat(1000);
        for _ in 0..1000 {
            splitter.push(piece.as_bytes(), &mut sink);
        }
        assert!(splitter.line.capacity() <= 2 * MAX_LINE_BYTES);
        splitter.finish(&mut sink);
        let (shown, dropped) = seen.unwrap();
        assert_eq!(shown + dropped, 1_000_000);
        assert_eq!(splitter.totals.overlong_lines, 1);
    }
}
