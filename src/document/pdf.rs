//! The text of a PDF, page by page.
//!
//! A PDF does not hold text but characters at places on a page. The library
//! finds these, and `layout` puts them into lines.

use std::collections::HashMap;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::thread;
use std::time::{Duration, Instant};

use hayro_interpret::font::{Glyph, GlyphRun};
use hayro_interpret::hayro_cmap::{BfString, WritingMode};
use hayro_interpret::hayro_syntax::object::{Dict, String as PdfString};
use hayro_interpret::hayro_syntax::{DecryptionError, LoadPdfError, Pdf};
use hayro_interpret::kurbo::{Affine, BezPath, Point, Rect};
use hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
    InterpreterCache, InterpreterSettings, SoftMask, interpret_page,
};

use super::{Format, Outcome, Request, guard, layout};
use crate::model::Error;
use crate::reader::{self, GAP, Line, ReadData, Reading, Span, View, plural};
use crate::resume::Resume;

/// For all pages that one command shows.
const MAX_TIME: Duration = Duration::from_secs(10);
/// The library follows references between objects by recursion.
const STACK_BYTES: usize = 64 * 1024 * 1024;
/// Far more than anyone can read on a page.
const MAX_GLYPHS: usize = 200_000;

enum Message {
    /// Comes first.
    Pages(usize),
    Page(Page),
    Failed(String),
}

struct Page {
    n: usize,
    text: String,
    /// Said instead if there is no text.
    note: Option<&'static str>,
}

pub(super) fn read(bytes: Vec<u8>, request: Request) -> Result<Outcome, Error> {
    let Request {
        path,
        spans,
        mut budget,
        col,
        ..
    } = request;
    let failed = |reason: String| reader::cannot_read(path, &io::Error::other(reason));
    let worker = Worker::start(bytes, spans.to_vec()).map_err(|error| failed(error.to_string()))?;
    let total = match worker.next() {
        Ok(Some(Message::Pages(total))) => total,
        Ok(Some(Message::Failed(reason))) | Err(reason) => return Err(failed(reason)),
        Ok(_) => return Err(failed("it could not be parsed".to_owned())),
    };
    let past_end = reader::past_end(path, spans, total, "page")?;
    let mut lines: Vec<Line> = Vec::new();
    let mut hidden = Vec::new();
    let mut refused = None;
    let mut unknown = 0;
    loop {
        let page = match worker.next() {
            Ok(Some(Message::Page(page))) => page,
            Ok(_) => break,
            Err(reason) => {
                let next = next_page(spans, lines.last().map(|line| line.n));
                if lines.is_empty() {
                    let n = next.unwrap_or(1);
                    return Err(failed(format!("page {n}: {reason}")));
                }
                refused = next;
                break;
            }
        };
        let n = page.n;
        if let Some(note) = page.note {
            let is_same = lines
                .last()
                .is_some_and(|last| last.heading && last.text == note && last.n + 1 == n);
            let prefix = GAP.len() + " page : ".len() + n.to_string().len();
            if !is_same && budget.admit(prefix, note).is_none() {
                refused = Some(n);
                break;
            }
            lines.push(Line {
                n,
                text: note.to_owned(),
                truncated_chars: 0,
                heading: true,
            });
            continue;
        }
        let skipped = page.text.char_indices().nth(col - 1);
        let Some((start, _)) = skipped else {
            let columns = plural(page.text.chars().count(), "character");
            return Err(Error::new(
                crate::model::ErrorCode::Usage,
                format!("column {col} is past the end of page {n}, which has {columns}"),
            ));
        };
        let text = &page.text[start..];
        let chars = text.chars().count();
        let prefix = GAP.len() + " page \n".len() + n.to_string().len();
        let Some(shown) = budget.admit_block(prefix, chars) else {
            refused = Some(n);
            break;
        };
        let end = text.char_indices().nth(shown);
        let mut text = &text[..end.map_or(text.len(), |(index, _)| index)];
        if shown < chars
            && let Some(index) = text.rfind('\n').filter(|index| index * 2 > text.len())
        {
            // Lines are not torn apart.
            text = &text[..=index];
        }
        unknown += text.matches(layout::UNKNOWN).count();
        let shown = text.chars().count();
        if shown < chars {
            hidden.push(Resume::Column {
                line: n,
                col: col + shown,
            });
        }
        lines.push(Line {
            n,
            text: text.to_owned(),
            truncated_chars: chars - shown,
            heading: false,
        });
    }
    let exists = |span: &&Span| span.start <= total.max(1);
    let rest: Vec<Span> = refused.map_or_else(Vec::new, |n| {
        let ahead = spans.iter().filter(exists);
        let ahead = ahead.filter(|span| span.end.is_none_or(|end| end >= n));
        let from = |span: &Span| Span {
            start: span.start.max(n),
            ..*span
        };
        ahead.map(from).collect()
    });
    if let Some(Span { start, end }) = rest.first().copied() {
        // Of a page that is longer than the budget, the rest comes first.
        hidden.push(Resume::Line { start, end });
    }
    let first = spans[0].start;
    let end = lines.last().map_or(0, |line| line.n);
    let has_text = lines.iter().any(|line| !line.heading);
    let note = if !has_text && !lines.is_empty() {
        Some("no text found".to_owned())
    } else if unknown > 0 {
        let count = plural(unknown, "unknown character");
        Some(format!("{count} shown as U+FFFD"))
    } else {
        None
    };
    let reading = Reading {
        data: ReadData {
            path: path.to_string_lossy().into_owned(),
            format: Some(Format::Pdf.name()),
            encoding: "utf-8".to_owned(),
            encoding_guessed: false,
            replacements: 0,
            start: first,
            end,
            col,
            total_lines: total,
            remaining_lines: total.saturating_sub(end),
            lines,
        },
        hidden,
        rest,
        past_end,
        has_outline: false,
        view: Some(View::Pdf),
        note,
        is_raw: false,
    };
    Ok(Outcome::Read(Box::new((reading, budget))))
}

/// The page that was being read when the last one shown was `last`.
fn next_page(spans: &[Span], last: Option<usize>) -> Option<usize> {
    let Some(last) = last else {
        return spans.first().map(|span| span.start);
    };
    let ahead = spans
        .iter()
        .find(|span| span.end.is_none_or(|end| end > last));
    ahead.map(|span| span.start.max(last + 1))
}

/// A thread that reads one page ahead.
struct Worker {
    messages: Receiver<Message>,
    is_cancelled: Arc<AtomicBool>,
    deadline: Instant,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.is_cancelled.store(true, Ordering::Relaxed);
    }
}

impl Worker {
    fn start(bytes: Vec<u8>, spans: Vec<Span>) -> io::Result<Self> {
        let (sender, messages) = sync_channel(1);
        let is_cancelled = Arc::new(AtomicBool::new(false));
        let worker = Self {
            messages,
            is_cancelled: Arc::clone(&is_cancelled),
            deadline: Instant::now() + MAX_TIME,
        };
        let run = move || {
            guard::limit_this_thread();
            let work = AssertUnwindSafe(|| send_pages(bytes, &spans, &sender, &is_cancelled));
            if catch_unwind(work).is_err() {
                let _ = sender.send(Message::Failed("the PDF is damaged".to_owned()));
            }
        };
        let thread = thread::Builder::new().name(guard::THREAD.to_owned());
        thread.stack_size(STACK_BYTES).spawn(run)?;
        Ok(worker)
    }

    /// `None` after the last page.
    fn next(&self) -> Result<Option<Message>, String> {
        loop {
            let left = self.deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                let seconds = MAX_TIME.as_secs();
                return Err(format!("it takes more than {seconds} seconds to read"));
            }
            match self
                .messages
                .recv_timeout(left.min(Duration::from_millis(50)))
            {
                Ok(Message::Failed(reason)) => return Err(reason),
                Ok(message) => return Ok(Some(message)),
                Err(RecvTimeoutError::Disconnected) => return Ok(None),
                Err(RecvTimeoutError::Timeout) if guard::is_exhausted() => {
                    return Err("it needs more than 1 GB of memory to read".to_owned());
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

/// Stops when nobody receives any more.
fn send_pages(
    bytes: Vec<u8>,
    spans: &[Span],
    sender: &SyncSender<Message>,
    is_cancelled: &AtomicBool,
) {
    let pdf = match Pdf::new(bytes) {
        Ok(pdf) => pdf,
        Err(error) => {
            let _ = sender.send(Message::Failed(why_not(error).to_owned()));
            return;
        }
    };
    let pages = pdf.pages();
    let total = pages.len();
    if sender.send(Message::Pages(total)).is_err() {
        return;
    }
    let cache = InterpreterCache::new();
    let wanted = spans
        .iter()
        .flat_map(|span| span.start..=span.end.unwrap_or(total).min(total));
    for n in wanted {
        let Some(page) = pages.get(n - 1) else {
            continue;
        };
        let (width, height) = page.render_dimensions();
        let area = Rect::new(0.0, 0.0, width.into(), height.into());
        let transform = Affine::new(page.initial_transform(true).as_coeffs());
        let settings = InterpreterSettings::default();
        let mut context = Context::new(transform, area, &cache, pdf.xref(), settings);
        let mut collector = Collector::new(area, is_cancelled);
        interpret_page(page, &mut context, &mut collector);
        if sender.send(Message::Page(collector.into_page(n))).is_err() {
            return;
        }
    }
}

fn why_not(error: LoadPdfError) -> &'static str {
    match error {
        LoadPdfError::Decryption(DecryptionError::PasswordProtected) => {
            "it is encrypted and needs a password, which ard does not take"
        }
        LoadPdfError::Decryption(_) => "it is encrypted in a way that is not supported",
        LoadPdfError::Invalid => "it is not a valid PDF",
    }
}

/// Takes the characters out of what is drawn.
struct Collector<'c> {
    area: Rect,
    is_cancelled: &'c AtomicBool,
    glyphs: Vec<layout::Glyph>,
    /// Where each character was drawn, by the cell of a grid. Bold text and
    /// shadows are sometimes made by drawing it twice.
    seen: HashMap<(char, i32, i32), Point>,
    /// The text that a part of the page says it stands for, until it is used.
    replacements: Vec<Option<String>>,
    unknown: usize,
    images: usize,
    drawings: usize,
}

impl<'c> Collector<'c> {
    fn new(area: Rect, is_cancelled: &'c AtomicBool) -> Self {
        Self {
            area,
            is_cancelled,
            glyphs: Vec::new(),
            seen: HashMap::new(),
            replacements: Vec::new(),
            unknown: 0,
            images: 0,
            drawings: 0,
        }
    }

    /// Pages can take very long, and only this is called while they are read.
    fn check(&self) {
        if self.is_cancelled.load(Ordering::Relaxed) {
            resume_unwind(Box::new(()));
        }
    }

    fn into_page(self, n: usize) -> Page {
        let known = self.glyphs.len() - self.unknown.min(self.glyphs.len());
        // The rest would tell nothing.
        let is_readable = known > self.unknown / 4;
        let text = if is_readable {
            layout::text(self.glyphs)
        } else {
            String::new()
        };
        let note = if !text.trim().is_empty() {
            None
        } else if self.unknown > 0 {
            Some("its text cannot be read: the fonts do not name their characters")
        } else if self.images > 0 {
            Some("no text, only images, as in a scan")
        } else if self.drawings > 0 {
            Some("no text, only drawings")
        } else {
            Some("empty")
        };
        Page { n, text, note }
    }

    /// Whether the character stands there already, or nearly there.
    fn is_repeated(&mut self, c: char, at: Point, size: f64) -> bool {
        const NEAR: f64 = 0.1;
        #[expect(clippy::cast_possible_truncation, reason = "a cast saturates")]
        let cell = |value: f64| (value / (NEAR * size)).floor() as i32;
        let (x, y) = (cell(at.x), cell(at.y));
        let around = (-1..=1).flat_map(|dx| (-1..=1).map(move |dy| (dx, dy)));
        let is_seen = around
            .filter_map(|(dx, dy)| {
                let cell = (c, x.saturating_add(dx), y.saturating_add(dy));
                self.seen.get(&cell)
            })
            .any(|before| before.distance(at) < NEAR * size);
        self.seen.insert((c, x, y), at);
        is_seen
    }
}

impl<'a> Device<'a> for Collector<'_> {
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        self.check();
        let is_vertical = run.writing_mode() == WritingMode::Vertical;
        for glyph in run.glyphs() {
            if self.glyphs.len() >= MAX_GLYPHS {
                return;
            }
            let advance = match &**glyph {
                Glyph::Outline(outline) => outline.advance_width(),
                Glyph::Type3(glyph) => glyph.advance_width(),
            };
            let transform = props.transform * glyph.transform();
            let origin = transform * Point::ZERO;
            let up = transform * Point::new(0.0, 1000.0) - origin;
            let right = transform * Point::new(1000.0, 0.0) - origin;
            let size = up.hypot();
            let is_usable = size > 0.01 && size.is_finite() && right.hypot() > 0.01;
            if !is_usable || !self.area.inflate(1.0, 1.0).contains(origin) {
                continue;
            }
            let (start, end, direction) = if is_vertical {
                let middle = origin + right * 0.5;
                (middle + up, middle, -up / size)
            } else {
                let width = f64::from(advance.unwrap_or(500.0)) / 1000.0;
                (origin, origin + right * width, right / right.hypot())
            };
            let text = match glyph.as_unicode() {
                Some(BfString::Char(c)) => c.to_string(),
                Some(BfString::String(text)) => text,
                None => match self.unnamed(glyph) {
                    Some(text) => text,
                    None => continue,
                },
            };
            if let Some(c) = text.chars().next().filter(|c| !c.is_whitespace())
                && c != layout::UNKNOWN
                && self.is_repeated(c, start, size)
            {
                continue;
            }
            self.glyphs.push(layout::Glyph {
                text,
                start: start.to_vec2(),
                end: end.to_vec2(),
                direction,
                size,
            });
        }
    }

    fn begin_marked_content(&mut self, _: &[u8], properties: Option<&Dict<'_>>) {
        let text = properties.and_then(|dict| dict.get::<PdfString<'_>>(b"ActualText".as_slice()));
        self.replacements
            .push(text.map(|text| decode(text.as_bytes())));
    }

    fn end_marked_content(&mut self) {
        self.replacements.pop();
    }

    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {
        self.check();
        self.images += 1;
    }

    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {
        self.check();
        self.drawings += 1;
    }

    fn push_clip_path(&mut self, _: &ClipPath) {
        self.check();
    }

    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'a>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
        self.check();
    }

    fn pop_clip(&mut self) {}

    fn pop_transparency_group(&mut self) {}
}

impl Collector<'_> {
    /// What a glyph shows whose font does not say it. `None` if it is part of a
    /// text that was given for several.
    fn unnamed(&mut self, glyph: &Glyph) -> Option<String> {
        if let Some(text) = self.replacements.iter_mut().rfind(|text| text.is_some()) {
            // An empty text stays, for the glyphs after this one.
            let text = std::mem::take(text.as_mut()?);
            return Some(text).filter(|text| !text.is_empty());
        }
        let code = u8::try_from(glyph.char_code()).ok();
        let code = code.map(char::from).filter(char::is_ascii_graphic);
        match (glyph, code) {
            // Fonts made of drawings, as TeX and plotting programs write them,
            // mostly keep the codes of ASCII.
            (Glyph::Type3(_), Some(c)) => Some(c.to_string()),
            _ => {
                self.unknown += 1;
                Some(layout::UNKNOWN.to_string())
            }
        }
    }
}

/// Text outside of the pages: UTF-16 or UTF-8 with a mark, or nearly Latin-1.
fn decode(bytes: &[u8]) -> String {
    if let Some(units) = bytes.strip_prefix(b"\xFE\xFF") {
        let units = units.as_chunks::<2>().0.iter();
        let units: Vec<u16> = units.map(|pair| u16::from_be_bytes(*pair)).collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(text) = bytes.strip_prefix(b"\xEF\xBB\xBF") {
        return String::from_utf8_lossy(text).into_owned();
    }
    bytes.iter().map(|byte| char::from(*byte)).collect()
}
