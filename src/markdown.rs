//! The sections of a Markdown file.
//!
//! A section is a heading with all that follows it up to the next heading of
//! the same or a higher level, so it holds the sections below it. What counts
//! as a heading is decided by a CommonMark parser: `#` in code, in comments or
//! in front matter is none.

use std::borrow::Cow;
use std::ops::Range;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

use crate::language::Language;
use crate::syntax::{Kind, Symbol};

/// Bytes of the names around a section. Longer ones are not spelled out.
const MAX_SCOPE: usize = 1000;
/// For headings that show nothing, such as `##`.
const UNTITLED: &str = "(untitled)";

struct Heading {
    level: usize,
    title: String,
    range: Range<usize>,
}

/// All sections, in the order of the file.
pub fn sections(text: &str, language: Language) -> Vec<Symbol> {
    let headings = match language {
        Language::Mdx => headings(&without_tags(text)),
        _ => headings(text),
    };
    let lines: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect();
    let line_of = |at: usize| lines.partition_point(|start| *start <= at);
    // Nearly every name would start with the title of the document.
    let has_title = headings.split_first().is_some_and(|(first, others)| {
        !others.is_empty() && others.iter().all(|other| other.level > first.level)
    });

    let mut sections: Vec<Symbol> = Vec::with_capacity(headings.len());
    // Those around the current heading, with their levels.
    let mut open: Vec<(usize, usize)> = Vec::new();
    let close = |sections: &mut Vec<Symbol>, index: usize, at: usize| {
        let section: &mut Symbol = &mut sections[index];
        let start = section.signature_range.start;
        section.end = line_of(start + text[start..at].trim_end().len().max(1) - 1);
    };
    for heading in headings {
        while let Some((_, index)) = open.pop_if(|(level, _)| *level >= heading.level) {
            close(&mut sections, index, heading.range.start);
        }
        let scope = open.last().map(|(_, index)| *index);
        let scope = scope.filter(|index| !(has_title && *index == 0));
        let scope = scope.map_or("", |index| sections[index].name.as_str());
        let name = if scope.is_empty() || scope.len() > MAX_SCOPE {
            heading.title.clone()
        } else {
            format!("{scope}::{}", heading.title)
        };
        let start = line_of(heading.range.start);
        let marks = "#".repeat(heading.level);
        sections.push(Symbol {
            kind: Kind::Section,
            name,
            start,
            end: start,
            depth: open.len(),
            signature: format!("{marks} {}", heading.title),
            signature_range: heading.range,
            is_declaration: false,
        });
        open.push((heading.level, sections.len() - 1));
    }
    for (_, index) in open {
        close(&mut sections, index, text.len());
    }
    sections
}

/// In MDX, unlike in HTML, a heading can stand directly below a tag. Lines that
/// are a tag and nothing else become blank, which leaves all others in place.
fn without_tags(text: &str) -> Cow<'_, str> {
    let is_tag = |line: &str| {
        let line = line.trim();
        line.len() > 2 && line.starts_with('<') && line.ends_with('>') && !line.starts_with("<!")
    };
    if !text.lines().any(is_tag) {
        return Cow::Borrowed(text);
    }
    let blank = |line: &str| match line.strip_suffix('\n') {
        Some(line) => " ".repeat(line.len()) + "\n",
        None => " ".repeat(line.len()),
    };
    let lines = text.split_inclusive('\n');
    let lines = lines.map(|line| match is_tag(line) {
        true => Cow::Owned(blank(line)),
        false => Cow::Borrowed(line),
    });
    Cow::Owned(lines.collect())
}

/// The headings outside of lists and quotations: those in them are parts of
/// what is listed or quoted and do not divide the document.
fn headings(text: &str) -> Vec<Heading> {
    let skipped = front_matter(text);
    let mut headings = Vec::new();
    let mut depth = 0;
    let mut current: Option<Heading> = None;
    for (event, range) in Parser::new_ext(&text[skipped..], options()).into_offset_iter() {
        match event {
            Event::Start(Tag::Heading { level, .. }) if depth == 0 => {
                current = Some(Heading {
                    level: level as usize,
                    title: String::new(),
                    range: range.start + skipped..range.end + skipped,
                });
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some(mut heading) = current.take() {
                    heading.title = tidy(&heading.title);
                    if heading.title.is_empty() {
                        heading.title = UNTITLED.to_owned();
                    }
                    headings.push(heading);
                }
            }
            Event::Start(Tag::BlockQuote(_) | Tag::List(_) | Tag::FootnoteDefinition(_)) => {
                depth += 1;
            }
            Event::End(TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::FootnoteDefinition) => {
                depth -= 1;
            }
            event => {
                if let Some(heading) = &mut current {
                    push_text(&mut heading.title, &event);
                }
            }
        }
    }
    headings
}

fn options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_HEADING_ATTRIBUTES
}

/// What a reader sees of inline markup: no backticks, link targets or tags.
fn push_text(out: &mut String, event: &Event) {
    match event {
        Event::Text(text) | Event::Code(text) => *out += text,
        Event::SoftBreak | Event::HardBreak => out.push(' '),
        Event::InlineHtml(tag) if tag.starts_with("<br") => out.push(' '),
        Event::FootnoteReference(name) => *out += &format!("[^{name}]"),
        _ => {}
    }
}

/// On one line, and without `{/* #id */}`, which sets the anchor in MDX.
fn tidy(title: &str) -> String {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    match title.rsplit_once("{/*") {
        Some((before, comment)) if comment.ends_with("*/}") => before.trim_end().to_owned(),
        _ => title,
    }
}

/// The title that a heading given as Markdown would have, such as
/// `## The [guide](a.md)`.
pub(crate) fn title_of(heading: &str) -> String {
    let marks = heading.len() - heading.trim_start_matches('#').len();
    let is_marked = (1..=6).contains(&marks) && heading[marks..].starts_with(' ');
    let text = if is_marked {
        &heading[marks..]
    } else {
        heading
    };
    let line = format!(
        "# {}",
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    );
    let mut title = String::new();
    for event in Parser::new_ext(&line, options()) {
        push_text(&mut title, &event);
    }
    tidy(&title)
}

/// Bytes of the YAML (`---`) or TOML (`+++`) settings at the start of a file,
/// in which `#` starts a comment. A `---` can also be a line across the page,
/// so what follows has to look like settings.
fn front_matter(text: &str) -> usize {
    let mut lines = text.split_inclusive('\n');
    let first = lines.next().unwrap_or_default();
    let fence = first.trim_end();
    if !matches!(fence, "---" | "+++") {
        return 0;
    }
    let mut length = first.len();
    let mut has_key = false;
    let mut is_empty = true;
    for line in lines {
        length += line.len();
        let content = line.trim_end();
        if content == fence || (fence == "---" && content == "...") {
            return if has_key || is_empty { length } else { 0 };
        }
        if content.is_empty() {
            continue;
        }
        is_empty = false;
        if fence == "+++" {
            has_key |= content.contains('=');
            continue;
        }
        let is_key = content.contains(": ") || content.ends_with(':');
        has_key |= is_key;
        // Values over several lines are indented.
        if !is_key && !content.starts_with([' ', '\t', '#', '-', ']', '}']) {
            return 0;
        }
    }
    0
}
