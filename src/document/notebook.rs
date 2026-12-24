//! Jupyter notebooks as their cells and text output.
//!
//! Jupyter writes each line of a cell as a string on a line of its own, so the
//! lines that are shown keep the numbers they have in the file. Notebooks that
//! are written in another way are numbered by what is shown.

use std::borrow::Cow;
use std::fmt;
use std::path::Path;

use serde::Deserialize;
use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;

use super::{Format, Outcome, Request};
use crate::budget::Budget;
use crate::config::Overrides;
use crate::encoding;
use crate::errors::Lines;
use crate::model::Error;
use crate::reader::{self, GAP, Line, ReadData, Reading, Span, View, plural};
use crate::resume::{Resume, command_line};

/// A longer output is shown by its first and last lines, unless just these
/// lines were asked for.
const MAX_OUTPUT_LINES: usize = 50;
const OUTPUT_HEAD: usize = 30;
const OUTPUT_TAIL: usize = 10;

/// The members of an object in their order, unparsed.
struct Object<'a>(Vec<(Cow<'a, str>, &'a RawValue)>);

impl<'de> Deserialize<'de> for Object<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Members;
        impl<'de> Visitor<'de> for Members {
            type Value = Object<'de>;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut members = Vec::new();
                while let Some(member) = map.next_entry()? {
                    members.push(member);
                }
                Ok(Object(members))
            }
        }
        deserializer.deserialize_map(Members)
    }
}

impl<'a> Object<'a> {
    fn parse(value: &'a RawValue) -> Option<Self> {
        serde_json::from_str(value.get()).ok()
    }

    fn get(&self, name: &str) -> Option<&'a RawValue> {
        let member = self.0.iter().find(|(key, _)| key == name);
        member.map(|(_, value)| *value)
    }

    fn list(&self, name: &str) -> Vec<&'a RawValue> {
        let list = self.get(name).map(RawValue::get);
        list.and_then(|list| serde_json::from_str(list).ok())
            .unwrap_or_default()
    }

    fn string(&self, name: &str) -> Option<String> {
        serde_json::from_str(self.get(name)?.get()).ok()
    }
}

/// What is shown of a notebook.
struct Listing<'a> {
    text: &'a str,
    /// Where each line of the file ends.
    breaks: Vec<usize>,
    lines: Vec<Shown>,
    /// Counts the pieces of output.
    outputs: usize,
}

struct Shown {
    n: usize,
    text: String,
    kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Where a cell starts.
    Cell,
    /// Says something about the notebook, or in place of a part of it.
    Note,
    Source,
    /// A line of the piece of output with this number.
    Output(usize),
    /// The same for a traceback, which has several lines on one of the file.
    Traceback(usize),
}

/// What a string of the notebook holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Text {
    Source,
    /// Can have control characters for a terminal.
    Output,
    Traceback,
}

impl Kind {
    fn is_heading(self) -> bool {
        matches!(self, Self::Cell | Self::Note)
    }
}

/// Reads the cells of a file that is a notebook by its name.
pub(super) fn read(bytes: &[u8], request: Request) -> Result<Outcome, Error> {
    let plain = |reason: &str| Ok(Outcome::Plain(format!("{reason}, shown as it is")));
    let Some((text, encoding, replacements)) = encoding::decode_bytes(bytes) else {
        return Err(reader::binary(request.path));
    };
    let root: Option<Object> = serde_json::from_str(&text).ok();
    let Some((root, cells)) = root.and_then(|root| {
        let cells = cells(&root)?;
        Some((root, cells))
    }) else {
        return plain("not a valid notebook");
    };
    let breaks = text.match_indices('\n').map(|(index, _)| index).collect();
    let mut listing = Listing {
        text: &text,
        breaks,
        lines: Vec::new(),
        outputs: 0,
    };
    for (index, cell) in cells.iter().enumerate() {
        listing.push_cell(index + 1, cell);
    }
    let count = cells.len();
    drop(root);
    let ends_in_break = text.is_empty() || text.ends_with('\n');
    let mut total_lines = listing.breaks.len() + usize::from(!ends_in_break);
    let is_renumbered = listing.shares_lines();
    if is_renumbered {
        total_lines = listing.renumber();
    }
    let view = View::Notebook {
        cells: count,
        is_renumbered,
    };
    let mut reading = select(&listing.lines, total_lines, view, request)?;
    reading.0.data.encoding = encoding.name();
    reading.0.data.encoding_guessed = encoding.is_guessed();
    reading.0.data.replacements = replacements;
    Ok(Outcome::Read(Box::new(reading)))
}

/// Version 3 of the format had worksheets around the cells.
fn cells<'a>(root: &Object<'a>) -> Option<Vec<Object<'a>>> {
    let cells = if root.get("cells").is_some() {
        root.get("nbformat").or(root.get("metadata"))?;
        root.list("cells")
    } else {
        let sheets = root.list("worksheets");
        let sheet = Object::parse(sheets.first()?)?;
        sheet.list("cells")
    };
    cells.into_iter().map(Object::parse).collect()
}

impl Listing<'_> {
    /// The line of the file that a part of its text starts on.
    fn line_of(&self, value: &RawValue) -> usize {
        self.line_at(value.get().as_ptr() as usize - self.text.as_ptr() as usize)
    }

    fn line_at(&self, offset: usize) -> usize {
        self.breaks.partition_point(|end| *end < offset) + 1
    }

    fn lines_of(&self, value: &RawValue) -> Lines {
        let start = value.get().as_ptr() as usize - self.text.as_ptr() as usize;
        Lines {
            start: self.line_at(start),
            end: self.line_at(start + value.get().len() - 1),
        }
    }

    fn push(&mut self, n: usize, text: String, kind: Kind) {
        self.lines.push(Shown { n, text, kind });
    }

    fn push_cell(&mut self, number: usize, cell: &Object) {
        let kind = cell.string("cell_type").unwrap_or_default();
        let count = cell.get("execution_count").or(cell.get("prompt_number"));
        let count = count.map(RawValue::get).filter(|count| *count != "null");
        let count = count.map_or_else(String::new, |count| format!(" [{count}]"));
        let source = cell.get("source").or(cell.get("input"));
        let first = cell.0.first().map(|(_, value)| self.line_of(value));
        let start = source.map_or(first, |source| {
            // The heading comes before every line of the cell.
            Some(first.unwrap_or(1).min(self.line_of(source)))
        });
        let kind = reader::on_one_line(&kind);
        let heading = format!("cell {number}: {kind}{count}");
        self.push(start.unwrap_or(1), heading, Kind::Cell);
        if let Some(source) = source {
            for (n, line) in self.lines_in(source, Text::Source) {
                self.push(n, without_data(&line), Kind::Source);
            }
        }
        if let Some(attachments) = cell.get("attachments").and_then(Object::parse) {
            for (name, value) in &attachments.0 {
                let Some(data) = Object::parse(value) else {
                    continue;
                };
                for (mime, content) in &data.0 {
                    let what = format!("attachment {}: {mime}", reader::on_one_line(name));
                    self.push_left_out(&what, mime, content);
                }
            }
        }
        let mut before = None;
        for output in cell.list("outputs") {
            if let Some(output) = Object::parse(output) {
                self.push_output(&output, &mut before);
            }
        }
    }

    /// `before` is the label of the last text, which need not be repeated.
    fn push_output(&mut self, output: &Object, before: &mut Option<&'static str>) {
        let kind = output.string("output_type").unwrap_or_default();
        if kind == "stream" {
            let name = output.string("name").or(output.string("stream"));
            let is_error = name.is_some_and(|name| name == "stderr");
            let label = if is_error { "stderr" } else { "output" };
            if let Some(text) = output.get("text") {
                self.push_text(label, text, before);
            }
            return;
        }
        if matches!(&kind[..], "error" | "pyerr") {
            return self.push_error(output, before);
        }
        let old = Object(output.0.iter().map(|(k, v)| (k.clone(), *v)).collect());
        let data = output.get("data").and_then(Object::parse);
        let is_old = data.is_none();
        let data = data.unwrap_or(old);
        // Version 3 has short names next to the other members.
        let names = |name: &str| -> Option<Cow<'static, str>> {
            let known = [
                ("text", "text/plain"),
                ("html", "text/html"),
                ("latex", "text/latex"),
                ("png", "image/png"),
                ("jpeg", "image/jpeg"),
                ("svg", "image/svg+xml"),
                ("javascript", "application/javascript"),
                ("json", "application/json"),
            ];
            if !is_old {
                return Some(Cow::Owned(reader::on_one_line(name)));
            }
            let found = known.iter().find(|(short, _)| *short == name);
            found.map(|(_, mime)| Cow::Borrowed(*mime))
        };
        let data: Vec<(Cow<str>, &RawValue)> = data
            .0
            .iter()
            .filter_map(|(name, value)| Some((names(name)?, *value)))
            .collect();
        let get = |mime: &str| data.iter().find(|(name, _)| name == mime);
        let has_image = data.iter().any(|(mime, _)| mime.starts_with("image/"));
        // Such as `<Figure size 640x480 with 1 Axes>`, which stands for the rest.
        let is_stand_in = |value: &RawValue| {
            let lines = self.lines_in(value, Text::Output);
            data.len() > 1 && lines.len() == 1 && lines[0].1.trim_start().starts_with('<')
        };
        let plain = get("text/plain").filter(|(_, value)| !is_stand_in(value));
        let text = plain
            .or_else(|| get("text/markdown"))
            .or_else(|| get("text/latex"))
            .map(|(_, value)| *value);
        if let Some(text) = text {
            self.push_text("output", text, before);
        }
        for (mime, value) in &data {
            if mime.starts_with("image/") || (!has_image && text.is_none() && mime != "text/plain")
            {
                self.push_left_out(&format!("output: {mime}"), mime, value);
                *before = None;
            }
        }
    }

    /// The traceback names the error. Without one, name and value do.
    fn push_error(&mut self, output: &Object, before: &mut Option<&'static str>) {
        let traceback = output.get("traceback");
        if let Some(traceback) = traceback
            && !self.lines_in(traceback, Text::Traceback).is_empty()
        {
            return self.push_text("error", traceback, before);
        }
        let part = |name: &str| output.string(name).unwrap_or_default();
        let text = format!("{}: {}", part("ename"), part("evalue"));
        let line = output.get("evalue").map_or(1, |value| self.line_of(value));
        *before = None;
        self.push(line, "error".to_owned(), Kind::Note);
        self.push(line, reader::on_one_line(&text), Kind::Source);
    }

    fn push_text(
        &mut self,
        label: &'static str,
        value: &RawValue,
        before: &mut Option<&'static str>,
    ) {
        let text = match label {
            "error" => Text::Traceback,
            _ => Text::Output,
        };
        let lines = self.lines_in(value, text);
        let Some((first, _)) = lines.first() else {
            return;
        };
        if *before != Some(label) {
            self.outputs += 1;
            self.push(*first, label.to_owned(), Kind::Note);
        }
        *before = Some(label);
        let kind = match label {
            "error" => Kind::Traceback(self.outputs),
            _ => Kind::Output(self.outputs),
        };
        for (n, line) in lines {
            self.push(n, line, kind);
        }
    }

    /// Says what is there instead of showing it.
    fn push_left_out(&mut self, what: &str, mime: &str, value: &RawValue) {
        let Lines { start, end } = self.lines_of(value);
        let is_encoded = !mime.starts_with("text/") && !mime.contains("xml");
        let bytes = value.get().len();
        let bytes = if is_encoded && value.get().starts_with('"') {
            bytes / 4 * 3
        } else {
            bytes
        };
        let size = size(bytes);
        let place = if end == start { "line" } else { "lines" };
        let range = reader::line_range(start, end);
        let text = format!("{what}, {size}, not shown ({place} {range} of the file)");
        self.push(start, text, Kind::Note);
    }

    /// The lines of a string or of a list of strings, and where each starts.
    fn lines_in(&self, value: &RawValue, kind: Text) -> Vec<(usize, String)> {
        let parts: Vec<&RawValue> =
            serde_json::from_str(value.get()).unwrap_or_else(|_| vec![value]);
        let mut lines = Assembler::default();
        for part in parts {
            let n = self.line_of(part);
            match serde_json::from_str::<Cow<str>>(part.get()) {
                // The strings of a traceback are lines without their breaks.
                Ok(text) if kind == Text::Traceback => {
                    lines.push(n, &without_escapes(&text), true);
                    lines.push(n, "\n", true);
                }
                Ok(text) if kind == Text::Output => lines.push(n, &without_escapes(&text), true),
                Ok(text) => lines.push(n, &text, false),
                // Half a surrogate pair is no character.
                Err(_) => lines.push(n, part.get(), false),
            }
        }
        lines.finish()
    }

    /// Whether lines that are shown share a line of the file, which leaves them
    /// without numbers of their own.
    fn shares_lines(&self) -> bool {
        let mut lines = self.lines.iter().filter(|line| !line.kind.is_heading());
        let mut before = lines.next();
        lines.any(|line| {
            let is_same = before.is_some_and(|before| {
                before.n == line.n && !matches!(line.kind, Kind::Traceback(_))
            });
            before = Some(line);
            is_same
        })
    }

    /// Counts the lines that are shown. Returns their number.
    fn renumber(&mut self) -> usize {
        let is_line = |line: &Shown| !line.kind.is_heading();
        let total = self.lines.iter().filter(|line| is_line(line)).count();
        let mut n = 1;
        for line in &mut self.lines {
            line.n = n.min(total);
            n += usize::from(is_line(line));
        }
        total
    }
}

/// Puts lines together from pieces, as a terminal shows them.
#[derive(Default)]
struct Assembler {
    lines: Vec<(usize, String)>,
    open: Option<(usize, String)>,
    /// The next text replaces that of the open line.
    is_at_start: bool,
}

impl Assembler {
    fn push(&mut self, n: usize, text: &str, is_output: bool) {
        for piece in text.split_inclusive('\n') {
            let (piece, is_complete) = match piece.strip_suffix('\n') {
                Some(piece) => (piece.strip_suffix('\r').unwrap_or(piece), true),
                None => (piece, false),
            };
            if is_output {
                // A progress bar draws the same line again and again.
                for part in piece.split_inclusive('\r') {
                    let (part, returns) = match part.strip_suffix('\r') {
                        Some(part) => (part, true),
                        None => (part, false),
                    };
                    self.extend(n, part);
                    self.is_at_start |= returns;
                }
            } else {
                self.extend(n, piece);
            }
            if is_complete {
                self.lines
                    .push(self.open.take().unwrap_or((n, String::new())));
                self.is_at_start = false;
            }
        }
    }

    fn extend(&mut self, n: usize, text: &str) {
        if text.is_empty() && self.open.is_some() {
            return;
        }
        match &mut self.open {
            Some(open) if !self.is_at_start => open.1 += text,
            open => *open = Some((n, text.to_owned())),
        }
        self.is_at_start = false;
    }

    fn finish(mut self) -> Vec<(usize, String)> {
        self.lines.extend(self.open);
        self.lines
    }
}

/// Leaves out what sets colors and moves the cursor.
fn without_escapes(text: &str) -> Cow<'_, str> {
    if !text.contains('\x1b') {
        return Cow::Borrowed(text);
    }
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            plain.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                chars.by_ref().find(|c| ('@'..='~').contains(c));
            }
            // A title or a link, which ends in BEL or in ESC \.
            Some(']') => {
                let end = chars.by_ref().find(|c| matches!(c, '\x07' | '\x1b'));
                if end == Some('\x1b') {
                    chars.next();
                }
            }
            _ => {}
        }
    }
    Cow::Owned(plain)
}

/// Pictures can also stand in the text of a cell, as `data:image/png;base64,...`.
fn without_data(line: &str) -> String {
    const MARK: &str = ";base64,";
    let mut out = String::new();
    let mut rest = line;
    while let Some(index) = rest.find(MARK) {
        let (before, data) = rest.split_at(index + MARK.len());
        let is_data = |c: char| c.is_ascii_alphanumeric() || "+/=-_".contains(c);
        let end = data.find(|c| !is_data(c)).unwrap_or(data.len());
        out += before;
        if end > 200 {
            out += &format!("[{} not shown]", size(end / 4 * 3));
        } else {
            out += &data[..end];
        }
        rest = &data[end..];
    }
    out + rest
}

fn size(bytes: usize) -> String {
    match bytes {
        0..1000 => plural(bytes, "byte"),
        1000..1_000_000 => format!("{} KB", bytes.div_ceil(1000)),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}

/// Takes the lines that were asked for, as far as the budget goes.
fn select(
    shown: &[Shown],
    total_lines: usize,
    view: View,
    request: Request,
) -> Result<(Reading, Budget), Error> {
    let Request {
        path,
        spans,
        mut budget,
        config,
        ..
    } = request;
    let past_end = reader::past_end(path, spans, total_lines, "line")?;
    let spans = spans.iter().filter(|span| span.start <= total_lines.max(1));
    let spans: Vec<Span> = spans.copied().collect();
    let mut lines: Vec<Line> = Vec::new();
    let mut hidden: Vec<Resume> = Vec::new();
    let mut refused = None;
    let cells = spans.iter().flat_map(|span| in_span(shown, *span, path));
    for cell in cells {
        let before = (budget.clone(), lines.len(), hidden.len());
        let mut left = &cell.lines[..];
        while !left.is_empty() {
            // Headings go with the text below them, and never stand alone if
            // that does not fit.
            let headings = left.iter().take_while(|line| line.heading).count();
            let (headings, others) = left.split_at(headings);
            let cost = |line: &Line| GAP.len() + 2 + line.text.chars().count();
            let mut prefix: usize = headings.iter().map(cost).sum();
            let text = others.first();
            if let Some(line) = text
                && !config.no_line_numbers
            {
                prefix += reader::line_prefix(line.n, "").len();
            }
            // Without text, the line break of the last heading is counted here.
            let prefix = if text.is_some() { prefix } else { prefix - 1 };
            let Some(clipped) = budget.admit(prefix, text.map_or("", |line| &line.text)) else {
                break;
            };
            lines.extend(headings.iter().cloned());
            left = others;
            let Some(line) = text else { break };
            let truncated_chars = clipped.truncated_chars;
            if truncated_chars > 0 {
                let width = line.text.chars().count();
                hidden.push(if width + prefix < config.max_chars.get() {
                    Resume::Whole {
                        line: line.n,
                        width,
                    }
                } else {
                    // Only the file itself can be read from the middle of a line.
                    Resume::Column {
                        line: line.n,
                        col: 1,
                    }
                });
            }
            lines.push(Line {
                n: line.n,
                text: clipped.text.to_owned(),
                truncated_chars,
                heading: false,
            });
            left = &others[1..];
        }
        // Output stands before the source in the file, but after it here.
        let Some(next) = left.iter().map(|line| line.n).min() else {
            continue;
        };
        let has_text = lines[..before.1].iter().any(|line| !line.heading);
        refused = Some(
            if has_text && before.0.used() * 2 > config.max_chars.get() {
                // Cells are kept together if that does not leave much of the budget.
                lines.truncate(before.1);
                hidden.truncate(before.2);
                budget.exhaust();
                cell.start
            } else {
                next.max(cell.start + usize::from(!cell.is_continued))
            },
        );
        break;
    }
    let first = spans[0].start;
    let is_ahead = |span: &&Span| refused.is_some_and(|n| span.end.is_none_or(|end| end >= n));
    let ahead = spans.iter().filter(is_ahead).map(|span| Span {
        start: span.start.max(refused.unwrap_or(1)),
        ..*span
    });
    let mut rest: Vec<Span> = ahead.collect();
    if let Some(span) = rest.first_mut()
        && span.start == first
        && lines.iter().any(|line| !line.heading)
    {
        // One line of the file has more text than fits. It cannot be continued
        // here, so the next command has to go past it.
        hidden.insert(
            0,
            Resume::Column {
                line: first,
                col: 1,
            },
        );
        span.start += 1;
        if span.end.is_some_and(|end| end < span.start) {
            rest.remove(0);
        }
    }
    if let Some(Span { start, end }) = rest.first().copied() {
        hidden.insert(0, Resume::Line { start, end });
    }
    let last = spans.last().and_then(|span| span.end);
    let end = match refused {
        Some(n) => (n - 1).max(first),
        None => last.unwrap_or(total_lines).min(total_lines),
    };
    let reading = Reading {
        data: ReadData {
            path: path.to_string_lossy().into_owned(),
            format: Some(Format::Notebook.name()),
            encoding: String::new(),
            encoding_guessed: false,
            replacements: 0,
            start: first,
            end,
            col: 1,
            total_lines,
            remaining_lines: total_lines - end.min(total_lines),
            lines,
        },
        hidden,
        rest,
        past_end,
        has_outline: false,
        view: Some(view),
        note: None,
        is_raw: false,
    };
    Ok((reading, budget))
}

/// What is shown of a cell.
struct Part {
    lines: Vec<Line>,
    /// The first line that was asked for.
    start: usize,
    /// The start of the cell was not asked for.
    is_continued: bool,
}

/// The cells of one range, with long output shortened.
fn in_span(shown: &[Shown], span: Span, path: &Path) -> Vec<Part> {
    let mut parts = Vec::new();
    for cell in shown.chunk_by(|_, line| line.kind != Kind::Cell) {
        let is_inside =
            |line: &&Shown| line.n >= span.start && span.end.is_none_or(|end| line.n <= end);
        let mut selected: Vec<&Shown> = cell.iter().filter(is_inside).collect();
        let Some(start) = selected.iter().map(|line| line.n).min() else {
            continue;
        };
        let mut lines = Vec::new();
        let is_continued = selected[0].kind != Kind::Cell;
        if is_continued {
            // In the order of the file, so that going on from any line shows
            // all that is after it.
            selected.sort_by_key(|line| line.n);
            lines.push(heading(start, format!("{}, continued", cell[0].text)));
        }
        let mut is_after_output = false;
        for part in selected.chunk_by(|a, b| a.kind == b.kind) {
            match part[0].kind {
                Kind::Source if is_continued && is_after_output => {
                    lines.push(heading(part[0].n, "source".to_owned()));
                }
                Kind::Output(_) | Kind::Traceback(_) => {
                    is_after_output = true;
                    let last = cell.iter().filter(|line| line.kind == part[0].kind);
                    let last = last.map(|line| line.n).max().unwrap_or(0);
                    // Nothing but this output was asked for.
                    let is_asked =
                        span.start >= part[0].n && span.end.is_some_and(|end| end <= last);
                    if part.len() > MAX_OUTPUT_LINES && !is_asked {
                        push_shortened(&mut lines, part, path);
                        continue;
                    }
                }
                _ => {}
            }
            lines.extend(part.iter().map(|line| as_line(line)));
        }
        parts.push(Part {
            lines,
            start,
            is_continued,
        });
    }
    if parts.is_empty() {
        let note = "nothing to show here; add --raw to read these lines of the file";
        parts.push(Part {
            lines: vec![heading(span.start, note.to_owned())],
            start: span.start,
            is_continued: true,
        });
    }
    parts
}

fn push_shortened(lines: &mut Vec<Line>, part: &[&Shown], path: &Path) {
    let (head, others) = part.split_at(OUTPUT_HEAD);
    let (left_out, tail) = others.split_at(others.len() - OUTPUT_TAIL);
    let (first, last) = (left_out[0].n, left_out[left_out.len() - 1].n);
    let resume = Resume::Line {
        start: first,
        end: Some(last),
    };
    let command = command_line(&resume.args(path, &Overrides::default()));
    let command = command.map_or_else(String::new, |command| format!(": {command}"));
    let count = plural(left_out.len(), "more line");
    lines.extend(head.iter().map(|line| as_line(line)));
    lines.push(heading(first, format!("{count} of output{command}")));
    lines.extend(tail.iter().map(|line| as_line(line)));
}

fn as_line(line: &Shown) -> Line {
    Line {
        n: line.n,
        text: line.text.clone(),
        truncated_chars: 0,
        heading: line.kind.is_heading(),
    }
}

fn heading(n: usize, text: String) -> Line {
    Line {
        n,
        text,
        truncated_chars: 0,
        heading: true,
    }
}
