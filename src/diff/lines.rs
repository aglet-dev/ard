//! The changed lines of one file, as they are printed.

use std::fmt::{self, Write};

use serde::{Serialize, Serializer};

use super::patch::{FilePatch, Op, Row};
use super::touched::Outlines;
use super::vcs::usage;
use crate::budget::{Budget, ClippedLine, elide_middle};
use crate::config::Config;
use crate::model::Error;
use crate::reader::{line_prefix, plural};

/// Shown for a `\r` at the end of a line where only some lines have one.
const CARRIAGE_RETURN: char = '\u{240D}';
const MAX_LABEL: usize = 200;
const HUNK_MARK: &str = "@@";

/// Lines that follow each other in the file.
#[derive(Debug, Serialize)]
pub struct Hunk {
    /// The function or type that the first change is in.
    pub symbol: Option<String>,
    pub lines: Vec<Line>,
    #[serde(skip)]
    label: String,
}

impl Hunk {
    /// Leaves out a name that the header gives already.
    pub fn forget_name(&mut self, name: &str) {
        if self.symbol.as_deref() == Some(name) {
            self.label.truncate(HUNK_MARK.len());
        }
    }
}

impl Serialize for Op {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(match self {
            Self::Context => "context",
            Self::Removed => "removed",
            Self::Added => "added",
        })
    }
}

#[derive(Debug, Serialize)]
pub struct Line {
    pub op: Op,
    /// Number in the old file. `None` for an added line.
    pub old: Option<usize>,
    /// Number in the new file. `None` for a removed line.
    pub new: Option<usize>,
    /// Column at which `text` starts.
    pub col: usize,
    pub text: String,
    /// Characters cut from the end.
    pub truncated_chars: usize,
    /// The file ends here, without a line break.
    pub no_newline: bool,
}

/// Lines of which a part was left out.
#[derive(Debug, Default)]
pub struct LongLines {
    /// Position among the lines of the diff, and the first hidden column.
    pub first: Option<(usize, usize)>,
    pub others: usize,
}

impl LongLines {
    fn add(&mut self, line: usize, col: usize) {
        match self.first {
            None => self.first = Some((line, col)),
            Some(_) => self.others += 1,
        }
    }

    pub fn others_note(&self) -> Option<String> {
        (self.others > 0).then(|| format!("also cut: {}", plural(self.others, "more line")))
    }
}

/// A line of the diff that is to be shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Selected {
    row: usize,
    starts_hunk: bool,
}

/// What fitted into one output.
pub struct Page {
    pub hunks: Vec<Hunk>,
    pub shown: usize,
    pub long: LongLines,
    /// First, last and total columns, if a part of one line was asked for.
    pub columns: Option<(usize, usize, usize)>,
}

/// The wanted changes with `context` lines around them. Lines of context have
/// to be wanted as well.
pub fn select(
    patch: &FilePatch,
    context: usize,
    is_wanted: impl Fn(&Row) -> bool,
) -> Vec<Selected> {
    let rows = &patch.rows;
    let mut keep = vec![false; rows.len()];
    for (index, row) in rows.iter().enumerate() {
        if row.op == Op::Context || !is_wanted(row) {
            continue;
        }
        keep[index] = true;
        let mut near = index;
        for _ in 0..context {
            if near == 0 || rows[near].starts_hunk {
                break;
            }
            near -= 1;
            keep[near] |= rows[near].op == Op::Context && is_wanted(&rows[near]);
        }
        let after = rows.iter().enumerate().skip(index + 1).take(context);
        for (near, row) in after.take_while(|(_, row)| !row.starts_hunk) {
            keep[near] |= row.op == Op::Context && is_wanted(row);
        }
    }
    let mut selected = Vec::new();
    let mut before = None;
    for (index, row) in rows.iter().enumerate().filter(|(index, _)| keep[*index]) {
        selected.push(Selected {
            row: index,
            starts_hunk: row.starts_hunk || before.is_none_or(|before| before + 1 != index),
        });
        before = Some(index);
    }
    selected
}

/// The lines after the first `skip` that fit.
pub fn page(
    patch: &FilePatch,
    outlines: Option<&Outlines>,
    selected: &[Selected],
    skip: usize,
    budget: &mut Budget,
    config: &Config,
) -> Page {
    let marks_returns = mixes_line_breaks(patch);
    let mut page = Page {
        hunks: Vec::new(),
        shown: 0,
        long: LongLines::default(),
        columns: None,
    };
    for (position, line) in selected.iter().enumerate().skip(skip) {
        let row = &patch.rows[line.row];
        let text = shown_text(patch, row, marks_returns);
        let total = text.chars().count();
        let opens = page.hunks.is_empty() || line.starts_hunk;
        // The line and what is above it go together.
        let mut after = budget.clone();
        let mut hunk = None;
        if opens {
            let opened = open_hunk(patch, outlines, &selected[position..]);
            if after.admit_chars(opened.label.chars().count(), 0).is_none() {
                break;
            }
            hunk = Some(opened);
        }
        let room = config.max_line_len.get();
        let start = if total > room {
            window(patch, line.row, marks_returns, room)
        } else {
            0
        };
        let mut shown = Line::new(row, start + 1);
        let prefix = shown.prefix().chars().count() + shown.suffix().len();
        let Some(chars) = after.admit_chars(prefix, total - start) else {
            break;
        };
        shown.text = text.chars().skip(start).take(chars).collect();
        shown.truncated_chars = total - start - chars;
        if start > 0 {
            page.long.add(position, 1);
        } else if shown.truncated_chars > 0 {
            page.long.add(position, chars + 1);
        }
        *budget = after;
        page.hunks.extend(hunk);
        let last = page.hunks.last_mut().expect("the first line opens one");
        last.lines.push(shown);
        page.shown += 1;
    }
    page
}

/// One line from a column on, without the line limit.
pub fn rest_of_line(
    patch: &FilePatch,
    outlines: Option<&Outlines>,
    selected: &[Selected],
    skip: usize,
    col: usize,
    config: &Config,
) -> Result<Page, Error> {
    let Some(line) = selected.get(skip) else {
        return Err(usage(
            "--col needs a line, and the file has none that changed",
        ));
    };
    let row = &patch.rows[line.row];
    let text = shown_text(patch, row, mixes_line_breaks(patch));
    let total = text.chars().count();
    if col > total.max(1) {
        let columns = plural(total, "column");
        return Err(usage(format!(
            "column {col} is past the end of the line, which has {columns}"
        )));
    }
    let mut hunk = open_hunk(patch, outlines, &selected[skip..]);
    let mut budget = Budget::without_line_limit(config);
    let mut shown = Line::new(row, col);
    // The line comes first: it has to move on, however small the budget is.
    let prefix = shown.prefix().chars().count() + shown.suffix().len();
    let chars = budget
        .admit_chars(prefix + hunk.label.chars().count() + 1, total - (col - 1))
        .expect("the first line is always admitted");
    shown.text = text.chars().skip(col - 1).take(chars).collect();
    shown.truncated_chars = total - (col - 1) - chars;
    let mut long = LongLines::default();
    if shown.truncated_chars > 0 {
        long.add(skip, col + chars);
    }
    hunk.lines.push(shown);
    Ok(Page {
        hunks: vec![hunk],
        shown: 1,
        long,
        columns: Some((col, col - 1 + chars, total)),
    })
}

fn open_hunk(patch: &FilePatch, outlines: Option<&Outlines>, rest: &[Selected]) -> Hunk {
    let length = rest.iter().skip(1).take_while(|line| !line.starts_hunk);
    let hunk = &rest[..=length.count()];
    let symbol = outlines.and_then(|outlines| {
        let rows = hunk.iter().map(|line| &patch.rows[line.row]);
        let is_change =
            |row: &&Row| row.op != Op::Context && !patch.raw_line(row).trim().is_empty();
        // After the last change of a hunk, its context still says where it is.
        let row = rows.clone().find(is_change).or(rows.clone().next())?;
        outlines.owner(row)
    });
    let label = match symbol {
        Some(symbol) => format!(
            "{HUNK_MARK} {} {}",
            symbol.kind.name(),
            elide_middle(&symbol.name, MAX_LABEL)
        ),
        None => HUNK_MARK.to_owned(),
    };
    Hunk {
        symbol: symbol.map(|symbol| symbol.name.clone()),
        lines: Vec::new(),
        label,
    }
}

/// Whether some changed lines end with `\r` and others do not. Only then does it
/// matter, and is made visible.
fn mixes_line_breaks(patch: &FilePatch) -> bool {
    let mut changed = patch.rows.iter().filter(|row| row.op != Op::Context);
    let has_return = |row: &Row| patch.raw_line(row).ends_with('\r');
    let first = changed.next().map(has_return);
    changed.any(|row| Some(has_return(row)) != first)
}

/// Says so if the change converts the line breaks.
pub fn line_break_note(patch: &FilePatch) -> Option<&'static str> {
    let all = |op: Op, has_return: bool| {
        let mut rows = patch.rows.iter().filter(|row| row.op == op).peekable();
        rows.peek().is_some() && rows.all(|row| patch.raw_line(row).ends_with('\r') == has_return)
    };
    if all(Op::Removed, true) && all(Op::Added, false) {
        Some("line breaks CRLF to LF")
    } else if all(Op::Removed, false) && all(Op::Added, true) {
        Some("line breaks LF to CRLF")
    } else {
        None
    }
}

fn shown_text(patch: &FilePatch, row: &Row, marks_returns: bool) -> String {
    let line = patch.raw_line(row);
    match line.strip_suffix('\r') {
        Some(line) if marks_returns && row.op != Op::Context => {
            format!("{line}{CARRIAGE_RETURN}")
        }
        Some(line) => line.to_owned(),
        None => line.to_owned(),
    }
}

/// Where to start showing a line that is too long: a little before the first
/// character that differs from the line it replaces.
fn window(patch: &FilePatch, index: usize, marks_returns: bool, room: usize) -> usize {
    let rows = &patch.rows;
    let op = rows[index].op;
    if op == Op::Context {
        return 0;
    }
    let is_changed = |index: &usize| rows[*index].op != Op::Context;
    let first = (0..=index).rev().take_while(is_changed).last();
    let block = first.unwrap_or(index)..rows.len();
    let block: Vec<usize> = block.take_while(is_changed).collect();
    let of = |op: Op| {
        block
            .iter()
            .copied()
            .filter(move |index| rows[*index].op == op)
    };
    let Some(position) = of(op).position(|other| other == index) else {
        return 0;
    };
    let other_op = match op {
        Op::Removed => Op::Added,
        _ => Op::Removed,
    };
    let Some(other) = of(other_op).nth(position) else {
        return 0;
    };
    let text = shown_text(patch, &rows[index], marks_returns);
    let other = shown_text(patch, &rows[other], marks_returns);
    let same = text.chars().zip(other.chars()).take_while(|(a, b)| a == b);
    let same = same.count();
    // As long as the difference shows, the line starts at its start.
    if same < room - room / 4 {
        return 0;
    }
    let last = text.chars().count().saturating_sub(room);
    (same - room / 4).min(last)
}

impl Line {
    fn new(row: &Row, col: usize) -> Self {
        Self {
            op: row.op,
            old: (row.op != Op::Added).then_some(row.old),
            new: (row.op != Op::Removed).then_some(row.new),
            col,
            text: String::new(),
            truncated_chars: 0,
            no_newline: row.is_unterminated,
        }
    }

    /// Number and mark: that of the old file for a removed line, else that of
    /// the new file.
    fn prefix(&self) -> String {
        let mark = match self.op {
            Op::Context => "",
            Op::Removed => "-",
            Op::Added => "+",
        };
        let n = self.new.or(self.old).unwrap_or_default();
        let before = match self.col {
            1 => String::new(),
            col => format!("[truncated {} chars] ...", col - 1),
        };
        line_prefix(n, mark) + &before
    }

    fn suffix(&self) -> &'static str {
        match (self.no_newline, self.op) {
            (true, Op::Removed | Op::Added) => "\n\\ no line break at the end of the file",
            _ => "",
        }
    }
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = ClippedLine {
            text: &self.text,
            truncated_chars: self.truncated_chars,
        };
        write!(f, "{}{text}{}", self.prefix(), self.suffix())
    }
}

/// Adds the lines to text output.
pub fn push(out: &mut String, hunks: &[Hunk]) {
    for hunk in hunks {
        *out += &hunk.label;
        out.push('\n');
        for line in &hunk.lines {
            let _ = writeln!(out, "{line}");
        }
    }
}
