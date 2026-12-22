//! Text encodings: detection, and decoding a file piece by piece.

use std::fs::File;
use std::io::{self, Read, Seek};

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::{CoderResult, DecoderResult, Encoding, UTF_8, UTF_16BE, UTF_16LE};

/// A NUL byte within this many leading bytes marks a file as binary.
const BINARY_CHECK_BYTES: u64 = 4096;
const CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextEncoding {
    encoding: &'static Encoding,
    has_bom: bool,
    /// Whether the encoding was inferred from the content. Guesses can be
    /// wrong, above all for short files.
    pub guessed: bool,
}

impl TextEncoding {
    /// Lower-case name, such as `utf-8`, `utf-8-bom`, `utf-16le` or `gbk`.
    pub fn name(&self) -> String {
        let name = self.encoding.name().to_ascii_lowercase();
        if self.has_bom && self.encoding == UTF_8 {
            name + "-bom"
        } else {
            name
        }
    }
}

/// Recognizes a byte order mark. Without one the file is taken for UTF-8,
/// which `decode` verifies. Returns `None` for a binary file.
pub fn sniff(file: &mut File) -> io::Result<Option<TextEncoding>> {
    let mut start = Vec::new();
    file.rewind()?;
    file.take(BINARY_CHECK_BYTES).read_to_end(&mut start)?;
    let bom = Encoding::for_bom(&start).map(|(encoding, _)| encoding);
    // UTF-32LE starts with the mark of UTF-16LE, and is not supported.
    let is_utf32 = start.starts_with(b"\xFF\xFE\0\0");
    let may_hold_nul = bom == Some(UTF_16LE) || bom == Some(UTF_16BE);
    if is_utf32 || (!may_hold_nul && start.contains(&0)) {
        return Ok(None);
    }
    Ok(Some(TextEncoding {
        encoding: bom.unwrap_or(UTF_8),
        has_bom: bom.is_some(),
        guessed: false,
    }))
}

/// Guesses the encoding of a file that is not UTF-8.
pub fn guess(file: &mut File) -> io::Result<TextEncoding> {
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
    for_each_chunk(file, |chunk, last| {
        detector.feed(chunk, last);
        true
    })?;
    Ok(TextEncoding {
        encoding: detector.guess(None, Utf8Detection::Deny),
        has_bom: false,
        guessed: true,
    })
}

/// Decodes the whole file and passes the text to `sink` piece by piece.
///
/// Returns `false` as soon as a file that was only presumed to be UTF-8 turns
/// out not to be. In every other encoding, malformed bytes become U+FFFD.
pub fn decode(
    file: &mut File,
    encoding: TextEncoding,
    mut sink: impl FnMut(&str),
) -> io::Result<bool> {
    let strict = encoding.encoding == UTF_8 && !encoding.has_bom;
    let mut decoder = encoding.encoding.new_decoder_with_bom_removal();
    let mut text = String::with_capacity(2 * CHUNK_BYTES);
    for_each_chunk(file, |mut chunk, last| {
        loop {
            text.clear();
            let (done, consumed) = if strict {
                let (result, consumed) =
                    decoder.decode_to_string_without_replacement(chunk, &mut text, last);
                if let DecoderResult::Malformed(..) = result {
                    return false;
                }
                (result == DecoderResult::InputEmpty, consumed)
            } else {
                let (result, consumed, _) = decoder.decode_to_string(chunk, &mut text, last);
                (result == CoderResult::InputEmpty, consumed)
            };
            sink(&text);
            if done {
                return true;
            }
            chunk = &chunk[consumed..];
        }
    })
}

/// Reads the file from its start. The last call has `last` set and an empty
/// chunk. Stops, returning `false`, when `visit` does.
fn for_each_chunk(file: &mut File, mut visit: impl FnMut(&[u8], bool) -> bool) -> io::Result<bool> {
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
