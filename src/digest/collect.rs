//! Keeps the lines of a log that may be shown, and chooses among them once the
//! log has ended.
//!
//! Lines arrive one by one and most are dropped at once, so memory does not
//! grow with the log.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use super::feed;
use super::recognise::{self, Rank};
use crate::budget::ClippedLine;
use crate::config::{Config, DEFAULT_MAX_LINE_LEN};
use crate::reader::{line_prefix, line_range, plural};

/// Lines of context after an error, and how many of them if each line is an
/// entry of its own.
const AFTER: usize = 12;
const AFTER_IN_RECORDS: usize = 2;
/// Of the lines after it, those that are not indented further than the error.
const AFTER_AT_SAME_LEVEL: usize = 5;
const BEFORE: usize = 1;
/// Calls shown of a stack trace.
const FRAMES: usize = 4;
/// Errors and possible errors that are held. Many times what can be shown.
const MAX_HELD: usize = 2000;
/// Errors held that say the same as one before.
const MAX_HELD_AGAIN: usize = 500;
/// Different messages that are told apart.
const MAX_GISTS: usize = 20_000;

/// A line, or several equal ones in a row.
#[derive(Debug, Clone)]
pub struct Unit {
    pub n: usize,
    pub count: usize,
    pub rank: Rank,
    /// Column at which `text` starts.
    pub col: usize,
    pub text: String,
    pub truncated_chars: usize,
    pub is_altered: bool,
    /// Lines with errors and possible errors before this one.
    before: Found,
    /// Characters it takes in text output.
    cost: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Found {
    pub errors: usize,
    pub possible: usize,
}

impl Found {
    fn add(&mut self, rank: Rank, count: usize) {
        match rank {
            Rank::Error => self.errors += count,
            Rank::Possible => self.possible += count,
            Rank::Plain => {}
        }
    }

    fn since(self, before: Self) -> Self {
        Self {
            errors: self.errors - before.errors,
            possible: self.possible - before.possible,
        }
    }
}

impl Unit {
    pub fn end(&self) -> usize {
        self.n + self.count - 1
    }

    fn after(&self) -> Found {
        let mut found = self.before;
        found.add(self.rank, self.count);
        found
    }

    /// Characters shown of the line, with marks for what was cut.
    pub fn shown(&self) -> String {
        let before = match self.col {
            1 => String::new(),
            col => format!("[truncated {} chars] ...", col - 1),
        };
        let text = ClippedLine {
            text: &self.text,
            truncated_chars: self.truncated_chars,
        };
        format!("{before}{text}")
    }

    /// Stands in for equal lines that follow, unless they are shorter.
    pub fn repeat_note(&self, has_numbers: bool) -> Option<String> {
        if self.count == 1 {
            return None;
        }
        let note = format!(
            "[ard: line {} repeated {} more times]",
            self.n,
            self.count - 1
        );
        let plain = (self.count - 1) * self.line_cost(has_numbers);
        (note.len() < plain).then_some(note)
    }

    fn line_cost(&self, has_numbers: bool) -> usize {
        let prefix = if has_numbers {
            line_prefix(self.end(), self.mark()).len()
        } else {
            0
        };
        let is_whole = self.col == 1 && self.truncated_chars == 0;
        let text = if is_whole {
            self.text.chars().count()
        } else {
            self.shown().chars().count()
        };
        prefix + text + 1
    }

    /// To be called once the line no longer changes.
    fn with_cost(mut self, has_numbers: bool) -> Rc<Self> {
        let line = self.line_cost(has_numbers);
        self.cost = match self.repeat_note(has_numbers) {
            Some(note) => line + note.len() + 1,
            None => line * self.count,
        };
        Rc::new(self)
    }

    /// The mark of a match in a search.
    pub fn mark(&self) -> &'static str {
        if self.rank == Rank::Error { ":" } else { "" }
    }
}

/// Lines that are not shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gap {
    pub start: usize,
    pub end: usize,
    pub found: Found,
}

#[derive(Debug)]
pub enum Row {
    Lines(Rc<Unit>),
    Gap(Gap),
}

/// An error or possible error, and the lines that go with it.
#[derive(Debug)]
struct Candidate {
    unit: Rc<Unit>,
    /// How many said the same before.
    repeats: usize,
    context: Vec<Rc<Unit>>,
    /// The empty line below. Shown if that closes a gap.
    blank: Option<Rc<Unit>>,
}

/// An error whose context is still arriving.
#[derive(Debug)]
struct Open {
    candidate: usize,
    indent: usize,
    limit: usize,
    same_level: usize,
    frames: usize,
    /// Shown only if the text after it still belongs to the error.
    blank: Option<Rc<Unit>>,
}

#[derive(Debug)]
pub struct Collector {
    max_chars: usize,
    max_line_len: usize,
    has_numbers: bool,

    /// Lines received so far, and what was found in them.
    pub lines: usize,
    pub found: Found,
    /// The last line, which may be repeated, its text in full, and where the
    /// message in it starts.
    current: Option<(Unit, String, usize)>,

    /// Everything, uncut, as long as it fits the budget.
    whole: Option<Vec<Rc<Unit>>>,
    whole_cost: usize,
    head: Vec<Rc<Unit>>,
    head_cost: usize,
    tail: VecDeque<Rc<Unit>>,
    tail_cost: usize,

    errors: Vec<Candidate>,
    possible: Vec<Candidate>,
    open: Vec<Open>,
    /// The last lines before the current one.
    recent: VecDeque<Rc<Unit>>,
    gists: HashMap<u64, usize>,
    held_again: usize,
}

impl Collector {
    pub fn new(config: &Config, has_numbers: bool) -> Self {
        let max_chars = config.max_chars.get();
        let max_line_len = config.max_line_len.get();
        // A line that fills the budget would leave no room for any other.
        let max_line_len = max_line_len.min((max_chars / 2).max(1));
        Self {
            max_chars,
            max_line_len,
            has_numbers,
            lines: 0,
            found: Found::default(),
            current: None,
            // A limit that was asked for holds in any case.
            whole: (config.max_line_len == DEFAULT_MAX_LINE_LEN).then(Vec::new),
            whole_cost: 0,
            head: Vec::new(),
            head_cost: 0,
            tail: VecDeque::new(),
            tail_cost: 0,
            errors: Vec::new(),
            possible: Vec::new(),
            open: Vec::new(),
            recent: VecDeque::new(),
            gists: HashMap::new(),
            held_again: 0,
        }
    }

    pub fn push(&mut self, line: feed::Line) {
        self.lines += 1;
        if let Some((unit, text, _)) = &mut self.current
            && line.dropped_chars == 0
            && *text == line.text
        {
            unit.count += 1;
            unit.is_altered |= line.is_altered;
            self.found.add(unit.rank, 1);
            return;
        }
        self.commit();
        let mut verdict = recognise::judge(&line.text[line.message_at..]);
        verdict.at += line.message_at;
        let before = self.found;
        self.found.add(verdict.rank, 1);
        let (col, text, truncated_chars) = self.cut(&line, verdict);
        let unit = Unit {
            n: self.lines,
            count: 1,
            rank: verdict.rank,
            col,
            text,
            truncated_chars,
            is_altered: line.is_altered,
            before,
            cost: 0,
        };
        let message_at = line.message_at;
        // Never equal to a line of which the end is not known.
        let (text, message_at) = if line.dropped_chars == 0 {
            (line.text.into_owned(), message_at)
        } else {
            ("\n".to_owned(), 0)
        };
        self.current = Some((unit, text, message_at));
    }

    /// Cuts a line to the limit. If the error in it is further on, the part
    /// around it is shown.
    fn cut(&self, line: &feed::Line, verdict: recognise::Verdict) -> (usize, String, usize) {
        let limit = self.max_line_len;
        let total = line.text.chars().count() + line.dropped_chars;
        if total <= limit {
            return (1, line.text.clone().into_owned(), 0);
        }
        let kept = line.text.chars().count();
        let start = match verdict.rank {
            Rank::Plain => 0,
            _ => {
                let place = line.text.floor_char_boundary(verdict.at);
                let place = line.text[..place].chars().count();
                let is_visible = place + limit / 4 <= limit;
                let start = if is_visible { 0 } else { place - limit / 4 };
                start.min(kept.saturating_sub(limit))
            }
        };
        let text: String = line.text.chars().skip(start).take(limit).collect();
        let shown = text.chars().count();
        (start + 1, text, total - start - shown)
    }

    /// Takes in the current line, which no longer changes.
    fn commit(&mut self) {
        let Some((unit, text, message_at)) = self.current.take() else {
            return;
        };
        if let Some(whole) = &mut self.whole {
            let is_known = text != "\n";
            let uncut = Unit {
                col: 1,
                truncated_chars: 0,
                text: text.clone(),
                ..unit.clone()
            };
            let uncut = uncut.with_cost(self.has_numbers);
            self.whole_cost += uncut.cost;
            if is_known && self.whole_cost <= self.max_chars {
                whole.push(uncut);
            } else {
                self.whole = None;
            }
        }
        let unit = unit.with_cost(self.has_numbers);
        if self.head_cost <= self.max_chars {
            self.head_cost += unit.cost;
            self.head.push(unit.clone());
        }
        self.tail_cost += unit.cost;
        self.tail.push_back(unit.clone());
        while let Some(first) = self.tail.front()
            && self.tail_cost - first.cost > self.max_chars
        {
            self.tail_cost -= first.cost;
            self.tail.pop_front();
        }

        let message = &text[message_at..];
        let matters = unit.rank != Rank::Plain || !self.open.is_empty();
        let is_record = matters && recognise::is_record(message);
        let indent = message.len() - message.trim_start().len();
        self.extend_open(&unit, message, indent, is_record);
        if unit.rank != Rank::Plain {
            self.hold(&unit, message, indent, is_record);
        }
        if message.trim().is_empty() || unit.rank == Rank::Error {
            self.recent.clear();
        } else {
            self.recent.push_back(unit);
            if self.recent.len() > BEFORE {
                self.recent.pop_front();
            }
        }
    }

    /// Adds the line to the errors that it still belongs to.
    fn extend_open(&mut self, unit: &Rc<Unit>, message: &str, indent: usize, is_record: bool) {
        let is_blank = message.trim().is_empty();
        let is_frame = is_frame(message);
        let is_next_test = !is_blank && recognise::is_next_test(message);
        let errors = &mut self.errors;
        self.open.retain_mut(|open| {
            let Candidate { context, blank, .. } = &mut errors[open.candidate];
            if is_blank {
                blank.get_or_insert_with(|| unit.clone());
                let is_second = open.blank.replace(unit.clone()).is_some();
                return !is_second;
            }
            let is_apart = open.blank.is_some() && indent <= open.indent;
            if unit.rank == Rank::Error || is_apart || is_next_test {
                return false;
            }
            if indent <= open.indent {
                if open.same_level == 0 {
                    return false;
                }
                open.same_level -= 1;
            }
            if is_record {
                open.limit = open.limit.min(AFTER_IN_RECORDS);
            }
            if is_frame {
                open.frames += 1;
                if open.frames > FRAMES {
                    return open.frames < 1000;
                }
            }
            let blank = open.blank.take().into_iter();
            for unit in blank.chain([unit.clone()]) {
                if open.limit == 0 {
                    return false;
                }
                open.limit -= 1;
                context.push(unit);
            }
            open.limit > 0
        });
    }

    fn hold(&mut self, unit: &Rc<Unit>, text: &str, indent: usize, is_record: bool) {
        let mut hasher = DefaultHasher::new();
        recognise::gist(text).hash(&mut hasher);
        let is_known = self.gists.len() < MAX_GISTS;
        let repeats = match self.gists.get_mut(&hasher.finish()) {
            Some(times) => {
                *times += 1;
                *times
            }
            None => {
                if is_known {
                    self.gists.insert(hasher.finish(), 0);
                }
                0
            }
        };
        let is_error = unit.rank == Rank::Error;
        let held = if is_error {
            &mut self.errors
        } else {
            &mut self.possible
        };
        if repeats > 0 {
            if self.held_again == MAX_HELD_AGAIN {
                return;
            }
            self.held_again += 1;
        } else if held.len() >= MAX_HELD + MAX_HELD_AGAIN {
            return;
        }
        let context = if is_error && !is_record {
            self.recent.iter().rev().cloned().collect()
        } else {
            Vec::new()
        };
        held.push(Candidate {
            unit: unit.clone(),
            repeats,
            context,
            blank: None,
        });
        if is_error {
            self.open.push(Open {
                candidate: self.errors.len() - 1,
                indent,
                limit: AFTER,
                same_level: AFTER_AT_SAME_LEVEL,
                frames: 0,
                blank: None,
            });
        }
    }

    /// Lines held, counting one that is held in several places each time.
    #[cfg(test)]
    pub fn held_lines(&self) -> usize {
        let candidates = self.errors.iter().chain(&self.possible);
        let context: usize = candidates.map(|held| held.context.len() + 2).sum();
        let ends = self.head.len() + self.tail.len();
        context + ends + self.recent.len() + self.whole.as_ref().map_or(0, Vec::len)
    }

    /// Chooses what to show.
    pub fn finish(mut self) -> Vec<Row> {
        self.commit();
        if let Some(whole) = self.whole {
            return whole.into_iter().map(Row::Lines).collect();
        }
        let mut choice = Choice::new(&self);
        choice.fill(&mut self);
        choice.rows(self.lines, self.found)
    }
}

/// Puts first what is said for the first time. The cause is most often the
/// first error or, if a build went on after harmless ones, among the last. So
/// they are taken from both ends in turn.
fn in_order_of_interest(candidates: &mut Vec<Candidate>) {
    candidates.sort_by_key(|candidate| (candidate.repeats, candidate.unit.n));
    let new = candidates.partition_point(|candidate| candidate.repeats == 0);
    let again = candidates.split_off(new);
    let mut ends: VecDeque<Candidate> = candidates.drain(..).collect();
    while let Some(first) = ends.pop_front() {
        candidates.push(first);
        candidates.extend(ends.pop_back());
    }
    candidates.extend(again);
}

/// A line of a stack trace.
fn is_frame(message: &str) -> bool {
    let text = message.trim_start();
    let is_indented = text.len() < message.len();
    let number = text.trim_start_matches('#');
    let digits = number.len()
        - number
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .len();
    let is_numbered = digits > 0
        && (text.starts_with('#') || number[digits..].starts_with(": "))
        && !number[digits..].starts_with(" |");
    is_indented && (text.starts_with("at ") || text.starts_with("... ") || is_numbered)
}

/// The lines to show, by their number, and what they cost.
struct Choice {
    max_chars: usize,
    lines: usize,
    gap_cost: usize,
    used: usize,
    shown: BTreeMap<usize, Rc<Unit>>,
}

impl Choice {
    fn new(collector: &Collector) -> Self {
        let widest = Gap {
            start: collector.lines,
            end: collector.lines,
            found: collector.found,
        };
        // Two different numbers, where the widest gap has the same one twice.
        let digits = collector.lines.to_string().len() + 2;
        let gap_cost = widest.to_string().len() + digits + 1;
        Self {
            max_chars: collector.max_chars,
            lines: collector.lines,
            gap_cost,
            used: gap_cost,
            shown: BTreeMap::new(),
        }
    }

    /// Adds a line if everything then costs at most `limit`.
    fn add(&mut self, unit: &Rc<Unit>, limit: usize) -> bool {
        if self.shown.contains_key(&unit.n) {
            return true;
        }
        let before = self.shown.range(..unit.n).next_back();
        let joins_before = unit.n == 1 || before.is_some_and(|(_, last)| last.end() + 1 == unit.n);
        let joins_after = unit.end() == self.lines || self.shown.contains_key(&(unit.end() + 1));
        // One gap becomes two, one or none.
        let used = self.used + self.gap_cost + unit.cost
            - self.gap_cost * (usize::from(joins_before) + usize::from(joins_after));
        if used > limit {
            return false;
        }
        self.used = used;
        self.shown.insert(unit.n, unit.clone());
        true
    }

    fn add_all<'a>(&mut self, units: impl IntoIterator<Item = &'a Rc<Unit>>, limit: usize) {
        for unit in units {
            if !self.add(unit, limit) {
                return;
            }
        }
    }

    /// Adds those that fit, also after one that does not.
    fn add_each<'a>(&mut self, units: impl IntoIterator<Item = &'a Rc<Unit>>, limit: usize) {
        for unit in units {
            self.add(unit, limit);
        }
    }

    fn is_shown(&self, n: usize) -> bool {
        let last = self.shown.range(..=n).next_back();
        last.is_some_and(|(_, unit)| unit.end() >= n)
    }

    fn fill(&mut self, collector: &mut Collector) {
        let max_chars = self.max_chars;
        let share = |percent: usize| max_chars * percent / 100;
        let has_errors = !collector.errors.is_empty();
        self.add_all(collector.tail.iter().rev(), share(25));
        self.add_all(&collector.head, self.used + share(10));

        // All errors first, then what goes with them. If there is no room for
        // that, it goes to the first and the last ones.
        in_order_of_interest(&mut collector.errors);
        let errors = collector.errors.iter();
        self.add_each(errors.map(|error| &error.unit), self.used + share(35));
        for only_shown in [true, false] {
            for error in &collector.errors {
                let is_shown = self.shown.contains_key(&error.unit.n);
                if is_shown || (!only_shown && self.add(&error.unit, share(90))) {
                    self.add_all(&error.context, share(90));
                }
            }
        }
        let blanks = collector
            .errors
            .iter()
            .filter_map(|error| error.blank.as_ref());
        for blank in blanks {
            if self.is_shown(blank.n - 1) && self.is_shown(blank.end() + 1) {
                self.add(blank, self.max_chars);
            }
        }
        in_order_of_interest(&mut collector.possible);
        let possible = share(if has_errors { 10 } else { 30 });
        let limit = self.max_chars.min(self.used + possible);
        let new = collector.possible.iter().filter(|line| line.repeats == 0);
        self.add_each(new.map(|line| &line.unit), limit);

        if self.shown.is_empty() {
            // The budget is too small for a line and the notes around it.
            let first = collector.errors.first().map(|error| &error.unit);
            if let Some(unit) = first.or(collector.tail.back()) {
                self.shown.insert(unit.n, unit.clone());
            }
        }
    }

    fn rows(self, lines: usize, found: Found) -> Vec<Row> {
        let mut rows = Vec::new();
        let mut next = 1;
        let mut before = Found::default();
        for (n, unit) in self.shown {
            if n > next {
                rows.push(Row::Gap(Gap {
                    start: next,
                    end: n - 1,
                    found: unit.before.since(before),
                }));
            }
            next = unit.end() + 1;
            before = unit.after();
            rows.push(Row::Lines(unit));
        }
        if next <= lines {
            rows.push(Row::Gap(Gap {
                start: next,
                end: lines,
                found: found.since(before),
            }));
        }
        rows
    }
}

impl std::fmt::Display for Gap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Found { errors, possible } = self.found;
        let lines = line_range(self.start, self.end);
        let noun = if self.start == self.end {
            "line"
        } else {
            "lines"
        };
        write!(f, "[ard: {noun} {lines} left out")?;
        match (errors, possible) {
            (0, 0) => {}
            (0, _) => write!(f, ": {}", plural(possible, "possible error"))?,
            (_, 0) => write!(f, ": {}", plural(errors, "error"))?,
            _ => write!(f, ": {}, {possible} possible", plural(errors, "error"))?,
        }
        write!(f, "]")
    }
}
