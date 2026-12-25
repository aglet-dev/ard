//! Shows a long log, or the output of a command, by its beginning, its end and
//! the errors in between.

mod collect;
pub(crate) mod feed;
pub mod recognise;
pub mod stdin;

use std::fmt::Write;
use std::io::{self, Read};
use std::path::Path;

use encoding_rs::Decoder;
use serde::Serialize;

use crate::config::{Config, Overrides};
use crate::content::Content;
use crate::encoding;
use crate::model::{Envelope, Error, ErrorCode};
use crate::places::Place;
use crate::reader::{self, Span, encoding_cell, header_path, line_prefix, plural};
use crate::resume::{Resume, command_line, json_args, push_limits};
use collect::{Collector, Found, Gap, Row};
use feed::{Splitter, Totals};
use recognise::Rank;

/// Ranges in the command that reads what was left out.
const MAX_NEXT_RANGES: usize = 10;
const STDIN: &str = "stdin";

#[derive(Debug)]
pub struct Digest {
    pub data: DigestData,
    rows: Vec<Row>,
    totals: Totals,
    has_numbers: bool,
}

/// The `data` object of `ard read --log --json` and of a log on standard input.
#[derive(Debug, Serialize)]
pub struct DigestData {
    /// `null` for standard input.
    pub path: Option<String>,
    pub encoding: String,
    pub encoding_guessed: bool,
    pub replacements: usize,
    pub total_lines: usize,
    /// Lines recognised as errors in the whole log, and those shown.
    pub error_lines: usize,
    pub error_lines_shown: usize,
    /// The same for lines that only hold a word such as "failed".
    pub possible_error_lines: usize,
    pub possible_error_lines_shown: usize,
    /// Progress messages that a carriage return replaced.
    pub overwritten: usize,
    /// The program was told to stop before the input ended.
    pub interrupted: bool,
    pub lines: Vec<Line>,
    pub left_out: Vec<LeftOut>,
}

#[derive(Debug, Serialize)]
pub struct Line {
    pub n: usize,
    /// How many equal lines this stands for: `n` to `n + count - 1`.
    pub count: usize,
    /// Column at which `text` starts.
    pub col: usize,
    pub text: String,
    pub truncated_chars: usize,
    pub error: bool,
}

#[derive(Debug, Serialize)]
pub struct LeftOut {
    pub start: usize,
    pub end: usize,
    pub errors: usize,
    pub possible_errors: usize,
}

/// Reads a saved log.
pub fn read_file(path: &Path, config: &Config) -> Result<Digest, Error> {
    let failed = |error| reader::cannot_read(path, &error);
    let mut file = Content::open(path)?;
    let Some(mut encoding) = encoding::sniff(&mut file).map_err(failed)? else {
        return Err(reader::binary(path));
    };
    let has_numbers = !config.no_line_numbers;
    loop {
        let mut log = Log::new(config, has_numbers);
        let decoded = encoding::decode(&mut file, encoding, |text| log.push(text.as_bytes()));
        let Some(replacements) = decoded.map_err(failed)? else {
            encoding = encoding::identify(&mut file).map_err(failed)?;
            continue;
        };
        let mut digest = log.finish(Some(path.to_string_lossy().into_owned()));
        digest.data.encoding = encoding.name();
        digest.data.encoding_guessed = encoding.is_guessed();
        digest.data.replacements = replacements;
        return Ok(digest);
    }
}

/// Reads the output of a command to its end, whatever is in it: a command whose
/// reader goes away is stopped by that.
pub fn read_stream(mut input: impl Read, config: &Config) -> Result<Digest, Error> {
    let failed = |error: io::Error| {
        let message = format!("cannot read standard input: {error}");
        Error::new(ErrorCode::Io, message)
    };
    // Its lines cannot be read again, so their numbers would be of no use.
    let mut stream = Stream::new(Log::new(config, false));
    let mut buffer = vec![0; 64 * 1024];
    let mut interrupted = false;
    loop {
        match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(length) => stream.push(&buffer[..length]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            // From `stdin::Input`: a signal ended the input, not the command.
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                interrupted = true;
                break;
            }
            Err(error) => return Err(failed(error)),
        }
    }
    let mut digest = stream.finish()?;
    digest.data.interrupted = interrupted;
    Ok(digest)
}

struct Log {
    splitter: Splitter,
    collector: Collector,
    has_numbers: bool,
}

impl Log {
    fn new(config: &Config, has_numbers: bool) -> Self {
        Self {
            splitter: Splitter::new(),
            collector: Collector::new(config, has_numbers),
            has_numbers,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        self.splitter
            .push(bytes, &mut |line| self.collector.push(line));
    }

    fn finish(mut self, path: Option<String>) -> Digest {
        self.splitter.finish(&mut |line| self.collector.push(line));
        let total_lines = self.collector.lines;
        let found = self.collector.found;
        let rows = self.collector.finish();
        let totals = self.splitter.totals;
        let mut left_out = Found::default();
        for row in &rows {
            if let Row::Gap(gap) = row {
                left_out.errors += gap.found.errors;
                left_out.possible += gap.found.possible;
            }
        }
        let data = DigestData {
            path,
            encoding: totals.guessed.clone().unwrap_or("utf-8".to_owned()),
            encoding_guessed: totals.guessed.is_some(),
            replacements: totals.replacements,
            total_lines,
            error_lines: found.errors,
            error_lines_shown: found.errors - left_out.errors,
            possible_error_lines: found.possible,
            possible_error_lines_shown: found.possible - left_out.possible,
            overwritten: totals.overwritten,
            interrupted: false,
            lines: Vec::new(),
            left_out: Vec::new(),
        };
        Digest {
            data,
            rows,
            totals,
            has_numbers: self.has_numbers,
        }
    }
}

/// Input that is read once: how it starts decides how it is decoded.
struct Stream {
    log: Log,
    /// The first bytes, until there are enough of them.
    start: Option<Vec<u8>>,
    /// For UTF-16, which some programs write on Windows.
    decoder: Option<(Decoder, String)>,
    is_binary: bool,
}

impl Stream {
    const START_BYTES: usize = 4096;

    fn new(log: Log) -> Self {
        Self {
            log,
            start: Some(Vec::new()),
            decoder: None,
            is_binary: false,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        let Some(start) = &mut self.start else {
            return self.decode(bytes, false);
        };
        start.extend_from_slice(bytes);
        if start.len() >= Self::START_BYTES {
            self.begin();
        }
    }

    fn begin(&mut self) {
        let start = self.start.take().unwrap_or_default();
        let bom = encoding_rs::Encoding::for_bom(&start);
        let is_wide = |encoding| encoding != encoding_rs::UTF_8;
        if let Some((encoding, _)) = bom.filter(|(encoding, _)| is_wide(*encoding)) {
            let decoder = encoding.new_decoder_with_bom_removal();
            self.decoder = Some((decoder, encoding.name().to_ascii_lowercase()));
        } else {
            self.is_binary = is_binary(&start);
        }
        let mark = bom.map_or(
            0,
            |(encoding, length)| {
                if is_wide(encoding) { 0 } else { length }
            },
        );
        self.decode(&start[mark..], false);
    }

    fn decode(&mut self, bytes: &[u8], last: bool) {
        if self.is_binary {
            return;
        }
        let Some((decoder, _)) = &mut self.decoder else {
            return self.log.push(bytes);
        };
        let room = decoder.max_utf8_buffer_length(bytes.len());
        let mut text = String::with_capacity(room.unwrap_or(4 * bytes.len() + 16));
        let _ = decoder.decode_to_string(bytes, &mut text, last);
        self.log.push(text.as_bytes());
    }

    fn finish(mut self) -> Result<Digest, Error> {
        if self.start.is_some() {
            self.begin();
        }
        if self.is_binary {
            let message = "standard input is binary data, not text";
            return Err(Error::new(ErrorCode::Binary, message));
        }
        self.decode(&[], true);
        let mut digest = self.log.finish(None);
        if let Some((_, name)) = self.decoder {
            digest.data.encoding = name;
        }
        Ok(digest)
    }
}

/// A single NUL can turn up in the output of a command, and that cannot be read
/// again. So it takes more of them than for a file.
pub(crate) fn is_binary(start: &[u8]) -> bool {
    if start.starts_with(b"%PDF-") {
        return true;
    }
    let is_odd = |byte: &&u8| matches!(byte, 0..=6 | 14..=26 | 28..=31);
    start.contains(&0) && start.iter().filter(is_odd).count() * 20 > start.len()
}

impl Digest {
    fn gaps(&self) -> impl Iterator<Item = &Gap> {
        self.rows.iter().filter_map(|row| match row {
            Row::Gap(gap) => Some(gap),
            Row::Lines(_) => None,
        })
    }

    fn shown_lines(&self) -> usize {
        let left_out: usize = self.gaps().map(|gap| gap.end - gap.start + 1).sum();
        self.data.total_lines - left_out
    }

    /// The ends of lines that were cut, as places in the file.
    fn cut_lines(&self) -> Vec<Resume> {
        let cut = self.rows.iter().filter_map(|row| match row {
            Row::Lines(unit) if unit.truncated_chars > 0 || unit.col > 1 => Some(unit),
            _ => None,
        });
        // Columns differ from those of the file where something was removed.
        cut.map(|unit| Resume::Column {
            line: unit.n,
            col: if unit.is_altered || unit.col > 1 {
                1
            } else {
                1 + unit.text.chars().count()
            },
        })
        .collect()
    }

    /// Text output. `path` is the file, or `None` for standard input.
    pub fn to_text(&self, path: Option<&Path>, limits: &Overrides) -> String {
        let mut out = self.header();
        for row in &self.rows {
            match row {
                Row::Gap(gap) => {
                    let _ = writeln!(out, "{gap}");
                }
                Row::Lines(unit) => {
                    let mut push = |n: usize| {
                        if self.has_numbers {
                            out += &line_prefix(n, unit.mark());
                        }
                        out += &unit.shown();
                        out.push('\n');
                    };
                    push(unit.n);
                    match unit.repeat_note(self.has_numbers) {
                        Some(note) => {
                            let _ = writeln!(out, "{note}");
                        }
                        None => (unit.n + 1..=unit.end()).for_each(push),
                    }
                }
            }
        }
        self.push_hints(&mut out, path, limits);
        out
    }

    fn header(&self) -> String {
        let data = &self.data;
        let name = data.path.as_deref().map(header_path);
        let total = plural(data.total_lines, "line");
        let is_cut = self.gaps().next().is_some();
        let lines = match (is_cut, data.total_lines) {
            (true, total) => format!("{} of {total} lines", self.shown_lines()),
            (false, 0) => "empty".to_owned(),
            (false, _) => total,
        };
        let mut header = format!("{}: {lines}", name.as_deref().unwrap_or(STDIN));
        let encoding = encoding_cell(&data.encoding, data.encoding_guessed, data.replacements);
        header += &encoding;
        if is_cut {
            header += &match (data.error_lines, data.error_lines_shown) {
                (0, _) => " | no error recognised, which does not prove success".to_owned(),
                (total, shown) => {
                    let shown = if shown == total {
                        "all".to_owned()
                    } else {
                        shown.to_string()
                    };
                    format!(
                        " | {} recognised, {shown} shown",
                        plural(total, "error line")
                    )
                }
            };
        }
        if data.overwritten > 0 {
            let progress = plural(data.overwritten, "overwritten progress message");
            let _ = write!(header, " | without {progress}");
        }
        if self.totals.times > 0 {
            header += " | without the time of each line";
        }
        if self.totals.overlong_lines > 0 {
            let lines = plural(self.totals.overlong_lines, "line");
            let limit = feed::MAX_LINE_BYTES / 1024;
            let _ = write!(header, " | {lines} searched for errors up to {limit} KB");
        }
        if data.interrupted {
            header += " | interrupted before the input ended";
        }
        if data.path.is_none() {
            header += " | exit code is ard's, not the command's, unless pipefail is set";
        }
        header + "\n"
    }

    fn push_hints(&self, out: &mut String, path: Option<&Path>, limits: &Overrides) {
        let cut = self.cut_lines();
        let is_cut = self.gaps().next().is_some();
        let Some(path) = path else {
            if is_cut || !cut.is_empty() {
                *out += "to read the rest: COMMAND > FILE 2>&1; echo \"exit code $?\"; ard read FILE --log\n";
            }
            return;
        };
        if !is_cut && cut.is_empty() {
            return;
        }
        reader::push_end_of_code(out, limits);
        if let Some(command) = is_cut.then(|| command_line(&self.next_args(path, limits))) {
            let _ = writeln!(out, "next: {}", command.unwrap_or_default());
            let more = self.gaps().count().saturating_sub(MAX_NEXT_RANGES);
            if more > 0 {
                let _ = writeln!(out, "then: {}", plural(more, "more range"));
            }
        }
        reader::push_cut_lines(out, &cut.iter().collect::<Vec<_>>(), path, limits);
    }

    /// The command for the lines that were left out.
    fn next_args(&self, path: &Path, limits: &Overrides) -> Vec<std::ffi::OsString> {
        let spans = self.gaps().take(MAX_NEXT_RANGES).map(|gap| Span {
            start: gap.start,
            end: Some(gap.end),
        });
        let place = Place {
            path: path.to_owned(),
            spans: spans.collect(),
        };
        let mut args = vec!["ard".into(), "read".into(), place.to_arg()];
        push_limits(&mut args, limits);
        if limits.no_line_numbers {
            args.push("-N".into());
        }
        args
    }

    pub fn to_envelope(mut self, path: Option<&Path>, limits: &Overrides) -> Envelope<DigestData> {
        let cut = self.cut_lines();
        let is_cut = self.gaps().next().is_some();
        let next = path.and_then(|path| {
            let args = if is_cut {
                self.next_args(path, limits)
            } else {
                cut.first()?.args(path, limits)
            };
            json_args(&args)
        });
        for row in std::mem::take(&mut self.rows) {
            match row {
                Row::Lines(unit) => self.data.lines.push(Line {
                    n: unit.n,
                    count: unit.count,
                    col: unit.col,
                    text: unit.text.clone(),
                    truncated_chars: unit.truncated_chars,
                    error: unit.rank == Rank::Error,
                }),
                Row::Gap(gap) => self.data.left_out.push(LeftOut {
                    start: gap.start,
                    end: gap.end,
                    errors: gap.found.errors,
                    possible_errors: gap.found.possible,
                }),
            }
        }
        let envelope = Envelope::success("read", self.data);
        if is_cut || !cut.is_empty() {
            envelope.truncated(next)
        } else {
            envelope
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::config::OnInvalid;

    fn config(max_chars: usize, max_line_len: usize) -> Config {
        let overrides = Overrides {
            max_chars: max_chars.try_into().ok(),
            max_line_len: max_line_len.try_into().ok(),
            ..Overrides::default()
        };
        Config::resolve(&overrides, OnInvalid::Reject, |_| None).unwrap()
    }

    fn digest(pieces: &[&[u8]], config: &Config, has_numbers: bool) -> Digest {
        let mut log = Log::new(config, has_numbers);
        pieces.iter().for_each(|piece| log.push(piece));
        log.finish(None)
    }

    fn body(digest: &Digest) -> String {
        let text = digest.to_text(None, &Overrides::default());
        let (_, body) = text.split_once('\n').unwrap();
        let hint = body.rfind("to read the rest: ").unwrap_or(body.len());
        body[..hint].to_owned()
    }

    /// Lines of many kinds in an order that looks random.
    fn sample(seed: u64, lines: usize) -> Vec<String> {
        let mut state = seed;
        let mut random = |below: u64| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) % below
        };
        let mut sample = Vec::new();
        while sample.len() < lines {
            let n = sample.len();
            let line = match random(20) {
                0 => format!("src/a.rs:{n}: error: case {}", random(9)),
                1 => format!("  thread {n} panicked at x"),
                2 => format!("step {n} failed to start"),
                3 => format!("retry {n}, request rejected"),
                4 => String::new(),
                5 => "x".repeat(random(900) as usize),
                6 => {
                    let times = random(30);
                    sample.extend((0..times).map(|_| "waiting for a lock".to_owned()));
                    continue;
                }
                7 => format!("漢字 {n}"),
                _ => format!("{}step {n} is done", " ".repeat(random(6) as usize)),
            };
            sample.push(line);
        }
        sample
    }

    #[test]
    fn every_line_is_shown_once_or_counted_as_left_out() {
        for seed in 0..60 {
            let lines = sample(seed, 20 + 7 * seed as usize);
            let text = lines.join("\n") + "\n";
            for (max_chars, max_line_len) in [(12_000, 300), (3000, 80), (900, 300), (400, 20)] {
                for has_numbers in [false, true] {
                    let config = config(max_chars, max_line_len);
                    let digest = digest(&[text.as_bytes()], &config, has_numbers);
                    let mut next = 1;
                    let (mut errors, mut possible) = (0, 0);
                    for row in &digest.rows {
                        let end = match row {
                            Row::Gap(gap) => {
                                assert_eq!(gap.start, next);
                                errors += gap.found.errors;
                                possible += gap.found.possible;
                                gap.end
                            }
                            Row::Lines(unit) => {
                                assert_eq!(unit.n, next);
                                for line in &lines[unit.n - 1..unit.end()] {
                                    let skipped = line.chars().skip(unit.col - 1);
                                    assert_eq!(
                                        skipped.clone().count(),
                                        unit.text.chars().count() + unit.truncated_chars
                                    );
                                    assert!(skipped.collect::<String>().starts_with(&unit.text));
                                    match recognise::judge(line).rank {
                                        Rank::Error => errors += 1,
                                        Rank::Possible => possible += 1,
                                        Rank::Plain => {}
                                    }
                                }
                                unit.end()
                            }
                        };
                        assert!(end >= next);
                        next = end + 1;
                    }
                    assert_eq!(next, lines.len() + 1);
                    let data = &digest.data;
                    assert_eq!(
                        (data.error_lines, data.possible_error_lines),
                        (errors, possible)
                    );
                    let length = body(&digest).chars().count();
                    assert!(length <= max_chars, "seed {seed}: {length} of {max_chars}");
                }
            }
        }
    }

    #[test]
    fn piece_boundaries_do_not_change_the_result() {
        let mut text = sample(7, 60).join("\r\n");
        text += "\n10%\r20%\r\u{1b}[31merror: 漢\u{1b}[0m\rdone\r\n";
        for limits in [config(12_000, 300), config(700, 40)] {
            let whole = body(&digest(&[text.as_bytes()], &limits, false));
            for size in [1, 2, 3, 7, 64] {
                let pieces: Vec<&[u8]> = text.as_bytes().chunks(size).collect();
                assert_eq!(body(&digest(&pieces, &limits, false)), whole, "{size}");
            }
        }
    }

    #[test]
    fn different_errors_come_before_repeated_ones() {
        let mut text = String::new();
        for n in 0..3000 {
            text += &format!("a.c:{n}:1: error: the same again\n");
            if n % 300 == 150 {
                text += &format!(
                    "error: number {} is special\n",
                    ["one", "two", "ten"][n / 300 % 3]
                );
            }
        }
        let shown = body(&digest(&[text.as_bytes()], &config(3000, 300), false));
        for word in ["one", "two", "ten"] {
            assert!(
                shown.contains(&format!("number {word} is special")),
                "{shown}"
            );
        }
    }

    #[test]
    fn what_is_held_does_not_grow_with_the_log() {
        let config = config(12_000, 300);
        let mut log = Log::new(&config, false);
        for n in 0..30_000_u64 {
            // Letters, so that every message is a new one.
            let word: String = n.to_string().bytes().map(|b| char::from(b + 50)).collect();
            log.push(
                format!("error: {word}\n  detail\n\nrequest {word} was rejected\n").as_bytes(),
            );
        }
        let held = log.collector.held_lines();
        assert!(held < 50_000, "{held}");
        let digest = log.finish(None);
        assert_eq!(digest.data.error_lines, 30_000);
        assert!(digest.data.error_lines_shown > 20);
    }

    #[test]
    fn an_odd_byte_does_not_make_output_binary() {
        assert!(!is_binary(b""));
        assert!(!is_binary(b"plain text\n"));
        assert!(!is_binary(&[&[0][..], &[b'a'; 100]].concat()));
        assert!(is_binary(b"%PDF-1.7\n1 0 obj\n"));
        assert!(is_binary(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01"));
    }

    #[test]
    fn names_of_cases_are_different() {
        // Guards the sample above: it must hold every kind of line.
        let kinds: HashSet<_> = sample(1, 500)
            .iter()
            .map(|line| recognise::judge(line).rank as u8)
            .collect();
        assert_eq!(kinds.len(), 3);
    }
}
