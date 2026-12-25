//! Searches standard input. It can be read only once, so everything that a
//! search asks of it, hints included, is found in one pass. Memory grows with
//! the longest line only.

use std::borrow::Cow;
use std::io::{self, Read};
use std::path::Path;

use encoding_rs::{Decoder, Encoding, UTF_8};

use super::scan::{Line, Needle, Scanner};
use crate::digest::feed::{LineDecoder, Totals};
use crate::digest::is_binary;
use crate::encoding::TextEncoding;
use crate::model::{Error, ErrorCode};

/// Bytes that are looked at to tell text from binary data.
const START_BYTES: usize = 4096;
const CHUNK_BYTES: usize = 64 * 1024;

/// How standard input is given as a path.
pub const STDIN: &str = "-";
/// How it is named among files.
pub(super) const LABEL: &str = "<stdin>";

pub fn is_stdin(path: &Path) -> bool {
    path.as_os_str() == STDIN
}

/// What a search found in standard input.
#[derive(Debug)]
pub struct Piped {
    /// Matching lines with their context, as for a file.
    pub(super) found: Result<(TextEncoding, Vec<Line>, usize), Error>,
    /// Lines that match each of the other patterns.
    pub(super) others: Vec<(String, usize)>,
    pub is_empty: bool,
    /// A signal ended the input before the command did.
    pub interrupted: bool,
}

impl Piped {
    /// For headers and messages.
    pub(super) fn note(&self) -> &'static str {
        if self.interrupted {
            " | interrupted before the input ended"
        } else {
            ""
        }
    }
}

/// Reads all of `input`, or with `is_brief` only up to the first match. Of the
/// `others`, only the number of matches is kept.
pub(super) fn scan(
    mut input: impl Read,
    needle: &Needle,
    others: &[(String, Needle)],
    is_brief: bool,
) -> Piped {
    let mut scanners = vec![Scanner::new(needle)];
    scanners.extend(others.iter().map(|(_, needle)| Scanner::new(needle)));
    let mut text = Text::new(if is_brief { 1 } else { CHUNK_BYTES });
    let mut buffer = vec![0; CHUNK_BYTES];
    let mut is_empty = true;
    let mut interrupted = false;
    let mut error = None;
    loop {
        match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(length) => {
                is_empty = false;
                text.push(&buffer[..length], &mut |block| {
                    scanners.iter_mut().for_each(|scanner| scanner.block(block));
                });
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            // From `digest::stdin::Input`.
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                interrupted = true;
                break;
            }
            Err(failure) => {
                let message = format!("cannot read standard input: {failure}");
                error = Some(Error::new(ErrorCode::Io, message));
                break;
            }
        }
        if is_brief && scanners[0].matches() > 0 {
            break;
        }
    }
    text.finish(&mut |block| {
        scanners.iter_mut().for_each(|scanner| scanner.block(block));
    });
    if text.is_binary {
        let message = "standard input is binary data, not text";
        error = Some(Error::new(ErrorCode::Binary, message));
    }
    let mut scanners = scanners.into_iter();
    let (lines, matches) = scanners
        .next()
        .unwrap_or_else(|| Scanner::new(needle))
        .take();
    let counts = scanners.map(|scanner| scanner.matches());
    Piped {
        found: match error {
            Some(error) => Err(error),
            None => Ok((text.encoding(), lines, needle.count(matches))),
        },
        others: others
            .iter()
            .map(|(name, _)| name.clone())
            .zip(counts)
            .collect(),
        is_empty,
        interrupted,
    }
}

/// Turns bytes into text, in blocks that end at line breaks.
struct Text {
    /// Bytes that a block has at least, unless it is the last one.
    min_block: usize,
    has_begun: bool,
    pending: Vec<u8>,
    /// Bytes at the start of `pending` that hold no line break.
    seen: usize,
    /// For UTF-16, which some programs write on Windows.
    wide: Option<(Decoder, &'static Encoding)>,
    lines: LineDecoder,
    totals: Totals,
    is_binary: bool,
}

type Sink<'a> = &'a mut dyn FnMut(&str);

impl Text {
    fn new(min_block: usize) -> Self {
        Self {
            min_block,
            has_begun: false,
            pending: Vec::new(),
            seen: 0,
            wide: None,
            lines: LineDecoder::new(),
            totals: Totals::default(),
            is_binary: false,
        }
    }

    fn push(&mut self, bytes: &[u8], sink: Sink) {
        if self.is_binary {
            return;
        }
        if !self.has_begun {
            self.pending.extend_from_slice(bytes);
            // To be brief means not to wait for more, either.
            if self.pending.len() >= START_BYTES || self.min_block == 1 {
                self.begin();
                self.pass_on(sink);
            }
            return;
        }
        self.extend(bytes, false);
        self.pass_on(sink);
    }

    fn finish(&mut self, sink: Sink) {
        if !self.has_begun {
            self.begin();
        }
        self.extend(&[], true);
        if !self.is_binary {
            let pending = std::mem::take(&mut self.pending);
            self.block(&pending, sink);
        }
    }

    fn begin(&mut self) {
        self.has_begun = true;
        let start = std::mem::take(&mut self.pending);
        match Encoding::for_bom(&start) {
            Some((encoding, length)) if encoding == UTF_8 => {
                self.pending = start[length..].to_vec();
            }
            Some((encoding, _)) => {
                self.wide = Some((encoding.new_decoder_with_bom_removal(), encoding));
                self.extend(&start, false);
            }
            None => {
                self.is_binary = is_binary(&start);
                self.pending = start;
            }
        }
    }

    fn extend(&mut self, bytes: &[u8], last: bool) {
        let Some((decoder, _)) = &mut self.wide else {
            self.pending.extend_from_slice(bytes);
            return;
        };
        let room = decoder.max_utf8_buffer_length(bytes.len());
        let mut text = String::with_capacity(room.unwrap_or(4 * bytes.len() + 16));
        let _ = decoder.decode_to_string(bytes, &mut text, last);
        self.pending.extend_from_slice(text.as_bytes());
    }

    /// Passes on the whole lines, if there are enough of them.
    fn pass_on(&mut self, sink: Sink) {
        if self.is_binary || self.pending.len() < self.min_block {
            return;
        }
        // Looking only at what is new keeps a huge line cheap.
        let new = &self.pending[self.seen..];
        let Some(end) = new.iter().rposition(|byte| *byte == b'\n') else {
            self.seen = self.pending.len();
            return;
        };
        let rest = self.pending.split_off(self.seen + end + 1);
        let block = std::mem::replace(&mut self.pending, rest);
        self.seen = self.pending.len();
        self.block(&block, sink);
    }

    fn block(&mut self, bytes: &[u8], sink: Sink) {
        if let Ok(text) = std::str::from_utf8(bytes) {
            return sink(text);
        }
        let mut text = String::with_capacity(bytes.len());
        for line in bytes.split_inclusive(|byte| *byte == b'\n') {
            let line: Cow<str> = self.lines.decode(line, &mut self.totals);
            text += &line;
        }
        sink(&text);
    }

    fn encoding(&self) -> TextEncoding {
        let wide = self.wide.as_ref().map(|(_, encoding)| *encoding);
        let guessed = self.totals.guessed.as_deref();
        TextEncoding::of_stream(wide, guessed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use regex::RegexBuilder;

    fn needle(pattern: &str) -> Needle {
        let regex = RegexBuilder::new(pattern).multi_line(true).build().unwrap();
        Needle::new(regex, pattern)
    }

    /// Hands out the pieces one by one.
    struct Pieces<'a>(Vec<&'a [u8]>);

    impl Read for Pieces<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.0.is_empty() {
                return Ok(0);
            }
            let piece = self.0.remove(0);
            buffer[..piece.len()].copy_from_slice(piece);
            Ok(piece.len())
        }
    }

    fn found(bytes: &[u8], size: usize, pattern: &str) -> (Vec<(usize, String)>, String) {
        let pieces = Pieces(bytes.chunks(size).collect());
        let piped = scan(pieces, &needle(pattern), &[], false);
        let (encoding, lines, matches) = piped.found.unwrap();
        assert_eq!(lines.len(), matches);
        let lines = lines.into_iter().map(|line| (line.n, line.text));
        (lines.collect(), encoding.name())
    }

    #[test]
    fn neither_pieces_nor_encodings_change_what_is_found() {
        let text = "eins\r\nzwei 漢字\n\nzwölf\nzwei";
        let expected = vec![
            (2, "zwei 漢字".to_owned()),
            (4, "zwölf".to_owned()),
            (5, "zwei".to_owned()),
        ];
        let utf16: Vec<u8> = "\u{FEFF}"
            .encode_utf16()
            .chain(text.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        let with_mark = [b"\xEF\xBB\xBF", text.as_bytes()].concat();
        for size in [1, 2, 3, 7, 64] {
            let check = |bytes: &[u8], name: &str| {
                let (lines, encoding) = found(bytes, size, "^zw");
                assert_eq!((&lines, encoding.as_str()), (&expected, name), "{size}");
            };
            check(text.as_bytes(), "utf-8");
            check(&with_mark, "utf-8");
            check(&utf16, "utf-16le");
        }
    }

    #[test]
    fn lines_can_have_different_encodings() {
        let (gbk, _, _) = encoding_rs::GBK.encode("错误:无法打开文件,请检查路径是否正确");
        let bytes = [&gbk[..], "\n错误: UTF-8\n".as_bytes()].concat();
        let (lines, encoding) = found(&bytes, 5, "^错误");
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(encoding, "gbk");
    }

    #[test]
    fn a_long_input_gives_the_same_as_its_lines() {
        let line = |n: usize| match n % 1000 {
            7 => format!("{}hit {n}\n", "x".repeat(200_000)),
            500 => format!("hit {n}\n"),
            _ => format!("line {n}\n"),
        };
        let text: String = (1..=3000).map(line).collect();
        let others = [("line".to_owned(), needle("^line"))];
        let piped = scan(text.as_bytes(), &needle(r"hit \d+$"), &others, false);
        let (_, lines, matches) = piped.found.unwrap();
        let numbers: Vec<usize> = lines.iter().map(|line| line.n).collect();
        assert_eq!(numbers, [7, 500, 1007, 1500, 2007, 2500]);
        assert_eq!((matches, piped.others[0].1), (6, 2994));
        assert!(!piped.is_empty && !piped.interrupted);
    }

    #[test]
    fn a_brief_search_does_not_wait_for_the_end() {
        struct Endless(usize);
        impl Read for Endless {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                self.0 += 1;
                assert!(self.0 < 5, "read on after the match");
                let line: &[u8] = if self.0 == 3 { b"ready\n" } else { b"wait\n" };
                buffer[..line.len()].copy_from_slice(line);
                Ok(line.len())
            }
        }
        let piped = scan(Endless(0), &needle("ready"), &[], true);
        assert_eq!(piped.found.unwrap().2, 1);
    }

    #[test]
    fn binary_data_is_refused_and_a_stray_nul_is_not() {
        let binary: Vec<u8> = (0..5000).map(|n| (n % 7) as u8).collect();
        let piped = scan(&binary[..], &needle("x"), &[], false);
        assert_eq!(piped.found.unwrap_err().code, ErrorCode::Binary);
        let (lines, _) = found(b"a\0 hit, and more text than that\n", 9, "hit");
        assert_eq!(lines.len(), 1);
    }
}
