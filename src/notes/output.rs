//! Notes as text and as JSON.

use std::ffi::OsString;
use std::fmt::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::compare::{closest, compare};
use super::snapshot::{Source, State, Target};
use super::{Checked, Query, place};
use crate::budget::Budget;
use crate::config::{Config, Overrides};
use crate::diff::lines::{self, Hunk};
use crate::errors::Lines;
use crate::model::{Envelope, Error, ErrorCode};
use crate::reader::{line_range, on_one_line, plural};
use crate::resume::{command_line, json_args, operand, push_limits};
use crate::session::{self, Session};

/// Lines around each change.
const CONTEXT: usize = 3;

/// A note in JSON.
#[derive(Debug, Serialize)]
pub struct NoteData {
    pub id: String,
    pub session: String,
    /// Where the file was looked for.
    pub root: String,
    /// From there, with `/`.
    pub path: String,
    pub target: Target,
    pub kind: Option<String>,
    /// For lines, the symbol that they were in.
    pub symbol: Option<String>,
    /// Where the text is now, or what has taken its place; `None` if that is not
    /// certain.
    pub start: Option<usize>,
    pub end: Option<usize>,
    pub state: State,
    pub reason: Option<String>,
    pub text: String,
    pub created_at: String,
    pub updated_at: String,
    pub expires_at: String,
    /// Where the text was when the note was written.
    pub recorded: Recorded,
}

#[derive(Debug, Serialize)]
pub struct Recorded {
    pub root: String,
    pub start: usize,
    pub end: usize,
    /// Whether that text was kept, and not only its fingerprint.
    pub has_text: bool,
}

impl From<&Checked> for NoteData {
    fn from(checked: &Checked) -> Self {
        let Checked { note, root, found } = checked;
        let snapshot = &note.snapshot;
        let symbol = snapshot.symbol.as_ref();
        Self {
            id: note.id.clone(),
            session: note.session.clone(),
            root: root.to_string_lossy().into_owned(),
            path: note.path.clone(),
            target: snapshot.target,
            kind: symbol.map(|symbol| symbol.kind.clone()),
            symbol: symbol.map(|symbol| symbol.name.clone()),
            start: found.now.map(|now| now.start),
            end: found.now.map(|now| now.end),
            state: found.state,
            reason: found.reason.clone(),
            text: note.text.clone(),
            created_at: time(note.created),
            updated_at: time(note.updated),
            expires_at: time(note.expires),
            recorded: Recorded {
                root: note.root.clone(),
                start: snapshot.start,
                end: snapshot.end,
                has_text: snapshot.original.is_some(),
            },
        }
    }
}

/// As in `2026-12-28T06:00:00Z`.
fn time(seconds: u64) -> String {
    let (days, rest) = (seconds / 86400, seconds % 86400);
    // Years begin in March here, so that a leap day comes last.
    let days = days + 719_468;
    let era = days / 146_097;
    let day_of_era = days % 146_097;
    let year = (day_of_era - day_of_era / 1460 + day_of_era / 36524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = era * 400 + year + u64::from(month <= 2);
    let (hour, minute, second) = (rest / 3600, rest / 60 % 60, rest % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

impl Checked {
    /// The file as commands take it, with the lines if they are known.
    fn place(&self) -> OsString {
        let path = place::shown(&self.root, Path::new(&self.note.path));
        let mut place = operand(&path);
        if let Some(now) = self.found.now {
            place.push(format!(":{}", line_range(now.start, now.end)));
        }
        place
    }

    fn shown_place(&self) -> String {
        on_one_line(&self.place().to_string_lossy())
    }

    /// As in `function open_file`.
    fn subject(&self) -> String {
        let snapshot = &self.note.snapshot;
        match (snapshot.target, &snapshot.symbol) {
            (Target::Symbol, Some(symbol)) => format!("{} {}", symbol.kind, symbol.name),
            (_, Some(symbol)) => format!("lines in {} {}", symbol.kind, symbol.name),
            (_, None) => "lines".to_owned(),
        }
    }

    fn state(&self) -> String {
        let snapshot = &self.note.snapshot;
        let reason = self.found.reason.as_deref().map(on_one_line);
        match self.found.state {
            State::Same => "same".to_owned(),
            State::Moved => format!("moved from {}", line_range(snapshot.start, snapshot.end)),
            State::Changed => match reason {
                Some(reason) => format!("changed, so outdated: {reason}"),
                None => "changed, so outdated".to_owned(),
            },
            State::Missing => format!("missing, so outdated: {}", reason.unwrap_or_default()),
        }
    }

    /// The command that shows what has changed.
    fn show_args(&self, root: Option<&Path>) -> Vec<OsString> {
        let mut args: Vec<OsString> = ["ard", "note", "show"].map(OsString::from).into();
        args.push(self.note.id.as_str().into());
        push_root(&mut args, root);
        args
    }

    fn line(&self, root: Option<&Path>, has_sessions: bool) -> String {
        let session = match has_sessions {
            true => format!(" | session {}", self.note.session),
            false => String::new(),
        };
        let command = match self.found.state.is_outdated() {
            true => command_line(&self.show_args(root)).map(|command| format!(" | {command}")),
            false => None,
        };
        format!(
            "{} {} {} | {}{session} | {}{}",
            self.note.id,
            self.shown_place(),
            on_one_line(&self.subject()),
            self.state(),
            on_one_line(&self.note.text),
            command.unwrap_or_default(),
        )
    }
}

fn push_root(args: &mut Vec<OsString>, root: Option<&Path>) {
    if let Some(root) = root {
        args.extend(["--root".into(), root.into()]);
    }
}

/// Notes that were written down.
#[derive(Debug)]
pub struct Added {
    pub(super) session: Session,
    pub(super) notes: Vec<Checked>,
}

#[derive(Debug, Serialize)]
pub struct AddedData {
    session: String,
    session_source: session::Source,
    notes: Vec<NoteData>,
}

impl Added {
    pub fn to_text(&self) -> String {
        let lines = self.notes.iter().map(|one| {
            let note = match one.note.snapshot.original {
                Some(_) => "",
                None => " | its text is too long to keep, so changes in it cannot be shown",
            };
            let (place, subject) = (one.shown_place(), on_one_line(&one.subject()));
            format!("noted {} | {place} {subject}{note}\n", one.note.id)
        });
        lines.collect()
    }

    pub fn to_envelope(&self) -> Envelope<AddedData> {
        Envelope::success(
            "note",
            AddedData {
                session: self.session.id.clone(),
                session_source: self.session.source,
                notes: self.notes.iter().map(NoteData::from).collect(),
            },
        )
    }
}

/// Numbers of notes that were deleted.
#[derive(Debug)]
pub struct Removed {
    pub(super) session: Session,
    pub(super) removed: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct RemovedData {
    session: String,
    session_source: session::Source,
    removed: Vec<String>,
}

impl Removed {
    pub fn to_text(&self) -> String {
        format!("removed {}\n", self.removed.join(", "))
    }

    pub fn to_envelope(&self) -> Envelope<RemovedData> {
        Envelope::success(
            "note",
            RemovedData {
                session: self.session.id.clone(),
                session_source: self.session.source,
                removed: self.removed.clone(),
            },
        )
    }
}

/// All notes that were asked for.
pub(super) struct Listed {
    /// In the order in which they are printed.
    pub notes: Vec<Checked>,
    /// Left out, as they are about other repositories than the one to look in.
    pub elsewhere: usize,
    /// Notes about the same files in another worktree, and the top of this one.
    pub in_other_worktree: Option<(usize, PathBuf)>,
    pub errors: Vec<String>,
    pub sessions: Vec<Session>,
}

/// The notes that fit into one output.
pub struct List {
    all: Listed,
    lines: Vec<String>,
    counts: Counts,
    query: Query,
}

#[derive(Debug, Default, Serialize)]
pub struct Counts {
    same: usize,
    moved: usize,
    changed: usize,
    missing: usize,
}

#[derive(Debug, Serialize)]
pub struct ListData {
    /// The first of those that were looked at.
    session: String,
    session_source: session::Source,
    sessions: Vec<String>,
    total: usize,
    counts: Counts,
    skipped: usize,
    remaining: usize,
    /// Notes that were left out, as they are about other repositories than `--root`.
    other_repositories: usize,
    notes: Vec<NoteData>,
}

impl List {
    pub(super) fn new(all: Listed, query: &Query, config: &Config) -> Self {
        let mut counts = Counts::default();
        for one in &all.notes {
            *match one.found.state {
                State::Same => &mut counts.same,
                State::Moved => &mut counts.moved,
                State::Changed => &mut counts.changed,
                State::Missing => &mut counts.missing,
            } += 1;
        }
        let has_sessions = all.sessions.len() > 1;
        // A conclusion is never cut short.
        let mut budget = Budget::without_line_limit(config);
        let mut lines = Vec::new();
        for one in all.notes.iter().skip(query.skip) {
            let line = one.line(query.root.as_deref(), has_sessions);
            let length = line.chars().count();
            let shown = budget.admit_chars(0, length);
            // The first one is, however small the budget: there has to be progress.
            if shown != Some(length) && !lines.is_empty() {
                break;
            }
            lines.push(line);
        }
        Self {
            all,
            lines,
            counts,
            query: query.clone(),
        }
    }

    /// Why some notes are missing.
    pub fn errors(&self) -> &[String] {
        &self.all.errors
    }

    fn remaining(&self) -> usize {
        let total = self.all.notes.len();
        total.saturating_sub(self.query.skip + self.lines.len())
    }

    fn next(&self, limits: &Overrides) -> Option<Vec<OsString>> {
        (self.remaining() > 0).then(|| self.args(self.query.skip + self.lines.len(), limits))
    }

    /// The command for the notes after the first `skip`.
    fn args(&self, skip: usize, limits: &Overrides) -> Vec<OsString> {
        let mut args: Vec<OsString> = ["ard", "note", "list"].map(OsString::from).into();
        args.extend(self.query.paths.iter().map(|path| operand(path)));
        for session in &self.query.sessions {
            args.extend(["--session".into(), session.into()]);
        }
        push_root(&mut args, self.query.root.as_deref());
        if skip > 0 {
            args.extend(["--skip".into(), skip.to_string().into()]);
        }
        push_limits(&mut args, limits);
        args
    }

    pub fn to_text(&self, limits: &Overrides) -> String {
        let total = self.all.notes.len();
        let names: Vec<&str> = self
            .all
            .sessions
            .iter()
            .map(|one| one.id.as_str())
            .collect();
        let sessions = match self.all.sessions[..] {
            [ref one] => format!("session {} ({})", one.id, one.source.name()),
            _ => format!("sessions {}", names.join(", ")),
        };
        let mut out = match total {
            0 => format!("no notes | {sessions}\n"),
            _ => {
                let Counts {
                    same,
                    moved,
                    changed,
                    missing,
                } = self.counts;
                let counts = [
                    (same, "same"),
                    (moved, "moved"),
                    (changed, "changed"),
                    (missing, "missing"),
                ];
                let counts = counts.iter().filter(|(count, _)| *count > 0);
                let counts: Vec<String> = counts
                    .map(|(count, name)| format!("{count} {name}"))
                    .collect();
                let first = self.query.skip + 1;
                let shown = match self.lines.len() {
                    count if count == total => plural(total, "note"),
                    0 => format!(
                        "none after {} of {}",
                        self.query.skip,
                        plural(total, "note")
                    ),
                    count => {
                        let shown = line_range(first, first + count - 1);
                        format!("{shown} of {}", plural(total, "note"))
                    }
                };
                format!("{shown} | {} | {sessions}\n", counts.join(", "))
            }
        };
        for line in &self.lines {
            out += line;
            out.push('\n');
        }
        if self.all.elsewhere > 0 {
            let count = plural(self.all.elsewhere, "note");
            let _ = writeln!(out, "left out: {count} about other repositories");
        }
        if let Some((count, top)) = &self.all.in_other_worktree {
            let mut args = self.args(0, limits);
            push_root(&mut args, Some(top));
            if let Some(command) = command_line(&args) {
                let count = plural(*count, "note");
                let _ = writeln!(
                    out,
                    "{count} from another worktree, checked here: {command}"
                );
            }
        }
        if let Some(command) = self.next(limits).and_then(|args| command_line(&args)) {
            let _ = writeln!(out, "next: {command}");
        }
        out
    }

    pub fn to_envelope(self, limits: &Overrides) -> Envelope<ListData> {
        let next = self.next(limits);
        let error = self.all.errors.first();
        let error = error.map(|error| Error::new(ErrorCode::Io, error));
        let total = self.all.notes.len();
        let shown = self.all.notes.iter();
        let shown = shown.skip(self.query.skip).take(self.lines.len());
        let first = &self.all.sessions[0];
        let data = ListData {
            session: first.id.clone(),
            session_source: first.source,
            sessions: self.all.sessions.iter().map(|one| one.id.clone()).collect(),
            total,
            skipped: self.query.skip.min(total),
            remaining: self.remaining(),
            other_repositories: self.all.elsewhere,
            notes: shown.map(NoteData::from).collect(),
            counts: self.counts,
        };
        let envelope = Envelope::success("note", data).incomplete(error);
        match next {
            Some(args) => envelope.truncated(json_args(&args)),
            None => envelope,
        }
    }
}

/// One note, and how its text differs from the one that it was written about.
pub struct Comparison {
    session: Session,
    checked: Checked,
    diff: Option<DiffData>,
    note: Option<&'static str>,
    root: Option<PathBuf>,
    hints: Vec<(&'static str, Position)>,
    is_truncated: bool,
}

/// Where to go on.
#[derive(Debug, Clone, Copy)]
struct Position {
    skip: usize,
    col: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct DiffData {
    /// The lines of the file as it is now that the old text is compared with. `None` if
    /// it is not there any more, so that all of its lines count as removed.
    with: Option<Compared>,
    total: usize,
    skipped: usize,
    remaining: usize,
    hunks: Vec<Hunk>,
}

#[derive(Debug, Serialize)]
struct Compared {
    start: usize,
    end: usize,
    /// Otherwise these are only the lines that are most like the old ones.
    is_certain: bool,
}

#[derive(Debug, Serialize)]
pub struct ComparisonData {
    session: String,
    session_source: session::Source,
    note: NoteData,
    /// `None` if the text is the same, or if there is nothing to compare.
    diff: Option<DiffData>,
    /// Why there is nothing to compare.
    diff_note: Option<&'static str>,
}

impl Comparison {
    pub(super) fn new(
        checked: Checked,
        source: Option<&Source>,
        session: Session,
        root: Option<&Path>,
        (skip, col): (usize, Option<usize>),
        config: &Config,
    ) -> Result<Self, Error> {
        let mut comparison = Self {
            session,
            diff: None,
            note: None,
            root: root.map(Path::to_owned),
            hints: Vec::new(),
            is_truncated: false,
            checked,
        };
        let Checked { note, found, .. } = &comparison.checked;
        if !found.state.is_outdated() {
            return Ok(comparison);
        }
        let Some(original) = &note.snapshot.original else {
            comparison.note =
                Some("the old text was too long to keep, so there is nothing to compare");
            return Ok(comparison);
        };
        let old: Vec<&str> = original.split('\n').collect();
        let source = source.filter(|source| source.total() > 0);
        let is_of_symbol = note.snapshot.target == Target::Symbol;
        let with = match (found.now, source) {
            (Some(lines), _) => Some((lines, true)),
            // There is no telling which of the symbols with the name it is.
            (None, Some(source)) if !is_of_symbol && found.state == State::Changed => {
                let all = Lines {
                    start: 1,
                    end: source.total(),
                };
                let near = closest(&old, &source.part(all));
                near.map(|(start, end)| {
                    let start = start + 1;
                    (Lines { start, end }, false)
                })
            }
            (None, _) if is_of_symbol && found.state == State::Changed => {
                comparison.note = Some("it is not certain what to compare the old text with");
                return Ok(comparison);
            }
            _ => None,
        };
        let new = match (source, with) {
            (Some(source), Some((lines, _))) => source.part(lines),
            _ => Vec::new(),
        };
        let new_start = with.map_or(1, |(lines, _)| lines.start);
        let patch = compare(&old, note.snapshot.start, &new, new_start);
        let selected = lines::select(&patch, CONTEXT, |_| true);
        let page = match col {
            Some(col) => lines::rest_of_line(&patch, None, &selected, skip, col, config)?,
            None => {
                let mut budget = Budget::new(config);
                lines::page(&patch, None, &selected, skip, &mut budget, config)
            }
        };
        let total = selected.len();
        let end = skip.min(total) + page.shown;
        if end < total {
            let position = Position {
                skip: end,
                col: None,
            };
            comparison.hints.push(("next", position));
        }
        if let Some((line, col)) = page.long.first {
            let position = Position {
                skip: line,
                col: Some(col),
            };
            comparison.hints.push(("cut line", position));
        }
        comparison.is_truncated = !comparison.hints.is_empty();
        comparison.diff = Some(DiffData {
            with: with.map(|(Lines { start, end }, is_certain)| Compared {
                start,
                end,
                is_certain,
            }),
            total,
            skipped: skip.min(total),
            remaining: total - end,
            hunks: page.hunks,
        });
        Ok(comparison)
    }

    fn args(&self, position: Position, limits: &Overrides) -> Vec<OsString> {
        let mut args = self.checked.show_args(self.root.as_deref());
        if position.skip > 0 {
            args.extend(["--skip".into(), position.skip.to_string().into()]);
        }
        if let Some(col) = position.col {
            args.extend(["--col".into(), col.to_string().into()]);
        }
        push_limits(&mut args, limits);
        args
    }

    pub fn to_text(&self, limits: &Overrides) -> String {
        let one = &self.checked;
        let mut out = format!(
            "{} | {} {} | {} | session {} | {}\n{}\n",
            one.note.id,
            one.shown_place(),
            on_one_line(&one.subject()),
            one.state(),
            one.note.session,
            time(one.note.updated),
            on_one_line(&one.note.text),
        );
        if let Some(diff) = &self.diff {
            out += &match &diff.with {
                Some(with) if with.is_certain => "changes since then:\n".to_owned(),
                Some(with) => {
                    let lines = line_range(with.start, with.end);
                    format!("changes, compared with lines {lines}, which are most like it:\n")
                }
                None => "the text that it was about:\n".to_owned(),
            };
            lines::push(&mut out, &diff.hunks);
        }
        if let Some(note) = self.note {
            out += note;
            out.push('\n');
        }
        for (label, position) in &self.hints {
            if let Some(command) = command_line(&self.args(*position, limits)) {
                let _ = writeln!(out, "{label}: {command}");
            }
        }
        if one.found.now.is_some()
            && self.diff.is_none()
            && let Some(command) = command_line(&["ard".into(), "read".into(), one.place()])
        {
            let _ = writeln!(out, "text: {command}");
        }
        out
    }

    pub fn to_envelope(self, limits: &Overrides) -> Envelope<ComparisonData> {
        let next = self.hints.first();
        let next = next.map(|(_, position)| self.args(*position, limits));
        let is_truncated = self.is_truncated;
        let data = ComparisonData {
            note: NoteData::from(&self.checked),
            session: self.session.id,
            session_source: self.session.source,
            diff: self.diff,
            diff_note: self.note,
        };
        let envelope = Envelope::success("note", data);
        match next.filter(|_| is_truncated) {
            Some(args) => envelope.truncated(json_args(&args)),
            None => envelope,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::time;

    #[test]
    fn times_are_those_of_the_calendar() {
        for (seconds, expected) in [
            (0, "1970-01-01T00:00:00Z"),
            (951_782_399, "2000-02-28T23:59:59Z"),
            (951_782_400, "2000-02-29T00:00:00Z"),
            (1_798_437_600, "2026-12-28T06:00:00Z"),
            (4_107_542_400, "2100-03-01T00:00:00Z"),
        ] {
            assert_eq!(time(seconds), expected);
        }
    }
}
