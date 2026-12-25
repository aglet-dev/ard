//! Text encodings: detection, and decoding a file piece by piece.

use std::io::{self, Cursor, Read, Seek};

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::{Decoder, DecoderResult, Encoding, UTF_8, UTF_16BE, UTF_16LE};

use crate::document::PDF_MARK;

/// A NUL byte within this many leading bytes marks a file as binary.
const BINARY_CHECK_BYTES: usize = 4096;
const CHUNK_BYTES: usize = 64 * 1024;
/// A file with malformed bytes still counts as UTF-8 if it holds more than
/// this many bytes of valid multi-byte characters per malformed sequence.
/// Legacy text forms such characters by chance only: GBK, Shift_JIS and the
/// like stay below one byte, and only very short texts get near the limit.
const UTF8_BYTES_PER_ERROR: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextEncoding {
    encoding: &'static Encoding,
    basis: Basis,
}

/// What an encoding was derived from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Basis {
    ByteOrderMark,
    /// UTF-8 is the default until a malformed byte turns up.
    Presumed,
    /// The non-ASCII bytes of the whole file.
    Content,
}

impl TextEncoding {
    /// For input that is decoded as it comes. `guessed` is the name of the one
    /// that lines have which are not UTF-8.
    pub(crate) fn of_stream(marked: Option<&'static Encoding>, guessed: Option<&str>) -> Self {
        let guessed = guessed.and_then(|name| Encoding::for_label(name.as_bytes()));
        let (encoding, basis) = match (marked, guessed) {
            (Some(marked), _) => (marked, Basis::ByteOrderMark),
            (None, Some(guessed)) => (guessed, Basis::Content),
            (None, None) => (UTF_8, Basis::Presumed),
        };
        Self { encoding, basis }
    }

    /// Lower-case name, such as `utf-8`, `utf-8-bom`, `utf-16le` or `gbk`.
    pub fn name(&self) -> String {
        let name = self.encoding.name().to_ascii_lowercase();
        if self.basis == Basis::ByteOrderMark && self.encoding == UTF_8 {
            name + "-bom"
        } else {
            name
        }
    }

    /// Whether this is a guess at a legacy encoding. Guesses can be wrong,
    /// above all for short files.
    pub fn is_guessed(&self) -> bool {
        self.basis == Basis::Content && self.encoding != UTF_8
    }

    /// Whether valid text needs no conversion, apart from a byte order mark.
    pub fn is_utf8(&self) -> bool {
        self.encoding == UTF_8
    }
}

/// Recognizes a byte order mark. Without one the file is taken for UTF-8,
/// which `decode` verifies. Returns `None` for a binary file.
pub fn sniff(file: &mut (impl Read + Seek)) -> io::Result<Option<TextEncoding>> {
    let mut start = Vec::new();
    file.rewind()?;
    file.by_ref()
        .take(BINARY_CHECK_BYTES as u64)
        .read_to_end(&mut start)?;
    Ok(sniff_bytes(&start))
}

/// Like `sniff`, for content that starts with `bytes`.
pub fn sniff_bytes(bytes: &[u8]) -> Option<TextEncoding> {
    let start = &bytes[..bytes.len().min(BINARY_CHECK_BYTES)];
    let bom = Encoding::for_bom(start).map(|(encoding, _)| encoding);
    // UTF-32LE starts with the mark of UTF-16LE, and is not supported.
    let is_utf32 = start.starts_with(b"\xFF\xFE\0\0");
    let may_hold_nul = bom == Some(UTF_16LE) || bom == Some(UTF_16BE);
    // Few PDF files have a NUL this early, but none is text.
    let is_pdf = start.starts_with(PDF_MARK);
    if is_utf32 || is_pdf || (!may_hold_nul && start.contains(&0)) {
        return None;
    }
    Some(TextEncoding {
        encoding: bom.unwrap_or(UTF_8),
        basis: bom.map_or(Basis::Presumed, |_| Basis::ByteOrderMark),
    })
}

/// Tells damaged UTF-8 from a legacy encoding, which is then guessed. For
/// files that are not valid UTF-8.
pub fn identify(file: &mut (impl Read + Seek)) -> io::Result<TextEncoding> {
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
    let mut utf8 = UTF_8.new_decoder_without_bom_handling();
    let mut text = String::with_capacity(2 * CHUNK_BYTES);
    let (mut multi_byte, mut errors) = (0, 0);
    for_each_chunk(file, |chunk, last| {
        detector.feed(chunk, last);
        decode_chunk(&mut utf8, chunk, last, &mut text, |piece, malformed| {
            multi_byte += piece.bytes().filter(|byte| !byte.is_ascii()).count();
            errors += usize::from(malformed);
            true
        })
    })?;
    let encoding = if multi_byte > UTF8_BYTES_PER_ERROR * errors {
        UTF_8
    } else {
        detector.guess(None, Utf8Detection::Deny)
    };
    Ok(TextEncoding {
        encoding,
        basis: Basis::Content,
    })
}

/// Decodes the whole file and passes the text to `sink` piece by piece. Every
/// malformed sequence becomes one U+FFFD; returns how many there were.
///
/// Returns `None` as soon as a file that was only presumed to be UTF-8 turns
/// out to be malformed.
pub fn decode(
    file: &mut (impl Read + Seek),
    encoding: TextEncoding,
    mut sink: impl FnMut(&str),
) -> io::Result<Option<usize>> {
    let mut decoder = encoding.encoding.new_decoder_with_bom_removal();
    let mut text = String::with_capacity(2 * CHUNK_BYTES);
    let mut errors = 0;
    let mut disproved = false;
    for_each_chunk(file, |chunk, last| {
        decode_chunk(&mut decoder, chunk, last, &mut text, |piece, malformed| {
            disproved = malformed && encoding.basis == Basis::Presumed;
            if disproved {
                return false;
            }
            sink(piece);
            if malformed {
                errors += 1;
                sink("\u{FFFD}");
            }
            true
        })
    })?;
    Ok((!disproved).then_some(errors))
}

/// Decodes content in memory the way files are decoded. Returns the text, its
/// encoding and the number of malformed sequences, or `None` if it is binary.
pub fn decode_bytes(bytes: &[u8]) -> Option<(String, TextEncoding, usize)> {
    let mut encoding = sniff_bytes(bytes)?;
    let mut file = Cursor::new(bytes);
    let mut text = String::new();
    let mut errors = decode(&mut file, encoding, |piece| text += piece).ok()?;
    if errors.is_none() {
        encoding = identify(&mut file).ok()?;
        text.clear();
        errors = decode(&mut file, encoding, |piece| text += piece).ok()?;
    }
    Some((text, encoding, errors.unwrap_or_default()))
}

/// Passes valid text to `visit`, and whether a malformed sequence follows it.
/// Stops, returning `false`, when `visit` does. `text` is a reused buffer.
fn decode_chunk(
    decoder: &mut Decoder,
    mut chunk: &[u8],
    last: bool,
    text: &mut String,
    mut visit: impl FnMut(&str, bool) -> bool,
) -> bool {
    loop {
        text.clear();
        let (result, consumed) = decoder.decode_to_string_without_replacement(chunk, text, last);
        if !visit(text, matches!(result, DecoderResult::Malformed(..))) {
            return false;
        }
        if result == DecoderResult::InputEmpty {
            return true;
        }
        chunk = &chunk[consumed..];
    }
}

/// Reads the file from its start. The last call has `last` set and an empty
/// chunk. Stops, returning `false`, when `visit` does.
fn for_each_chunk(
    file: &mut (impl Read + Seek),
    mut visit: impl FnMut(&[u8], bool) -> bool,
) -> io::Result<bool> {
    file.rewind()?;
    let mut buffer = vec![0; CHUNK_BYTES];
    loop {
        let length = match file.read(&mut buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        let last = length == 0;
        if !visit(&buffer[..length], last) {
            return Ok(false);
        }
        if last {
            return Ok(true);
        }
    }
}
