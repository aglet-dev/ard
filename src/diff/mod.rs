//! Shows what changed between two states of a git or jj repository.
//!
//! A change that fits the budget is printed whole. Of a larger one there is an
//! overview first: every file with the functions touched in it. From there, one
//! file or one function is the next command.

pub(crate) mod git;
pub(crate) mod jj;
pub(crate) mod lines;
pub(crate) mod patch;
mod touched;
pub(crate) mod vcs;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use serde::Serialize;

use self::git::{MODE_SUBMODULE, exists};
use self::jj::STALE;
use self::lines::{Hunk, LongLines, Selected};
use self::patch::{FilePatch, Op};
use self::touched::{Fate, Outlines, Touched, is_part, is_source};
use self::vcs::{Change, Resolved, Status, WHOLE_FILE, failure, usage};
use crate::budget::{Budget, elide_middle};
use crate::config::{Config, Overrides};
use crate::language::Language;
use crate::model::{Envelope, Error, ErrorCode};
use crate::reader::{encoding_note, header_path, on_one_line, plural, truncation_note};
use crate::resume::{command_line, json_args, operand, shell_word};
use crate::similar;
use crate::symbol::{self, Name};
use crate::syntax::Symbol;

pub use self::vcs::Request;

/// Unchanged lines around a change.
const CONTEXT: usize = 3;
/// Header and hints share 500 characters.
const MAX_HEADER_TITLE: usize = 100;
const MAX_HEADER_NAME: usize = 120;
const MAX_NOTE: usize = 150;
const MAX_SUGGESTIONS: usize = 5;
const MAX_DIRECTORIES: usize = 8;
/// Files that are read at a time while the overview grows.
const FILES_AT_ONCE: usize = 48;
/// The least that a changed line takes in the output.
const MIN_LINE: usize = 8;

/// What to show of the change.
#[derive(Debug, Default)]
pub struct Query {
    pub request: Request,
    /// An overview, even if the whole change would fit.
    pub stat: bool,
    /// Files, symbols or lines to pass over, whichever the output lists.
    pub skip: usize,
    /// Print one line from this column on.
    pub col: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum View {
    /// Files, with the names of what changed in them.
    Overview,
    /// The symbols touched in one file.
    Symbols,
    Lines,
}

/// The `data` object of `ard diff --json`.
#[derive(Debug, Serialize)]
pub struct DiffData {
    pub vcs: &'static str,
    /// What is compared, in words.
    pub comparison: String,
    pub view: View,
    /// The symbol that was asked for.
    pub symbol: Option<Touched>,
    pub total_files: usize,
    /// How many of them are not tracked yet. An overview does not read all of
    /// them, so its sums leave them out.
    pub untracked_files: usize,
    pub added: usize,
    pub removed: usize,
    /// Files in an overview, else symbols or lines of the one file.
    pub skipped: usize,
    pub remaining: usize,
    pub files: Vec<FileData>,
    /// Where the files are, if an overview does not hold all of them.
    pub directories: Vec<Directory>,
}

/// Can stand in place of a file, to see only what changed below it.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Directory {
    pub path: String,
    pub files: usize,
}

#[derive(Debug, Serialize)]
pub struct FileData {
    /// From the current directory, as every command takes it.
    pub path: String,
    /// Where a renamed or copied file comes from.
    pub old_path: Option<String>,
    pub status: &'static str,
    pub untracked: bool,
    pub conflict: bool,
    pub binary: bool,
    /// As Git writes them, such as `100644`. `None` where there is no file.
    pub old_mode: Option<String>,
    pub new_mode: Option<String>,
    /// `None` for a binary file and one that was not read.
    pub added: Option<usize>,
    pub removed: Option<usize>,
    /// The file has syntax errors, so symbols may be missing.
    pub partial: bool,
    /// `None` where the output does not list them.
    pub symbols: Option<Vec<Touched>>,
    /// Symbols that did not fit into the line of the file.
    pub more_symbols: usize,
    pub hunks: Option<Vec<Hunk>>,
}

/// A command to go on with.
#[derive(Debug)]
struct Hint {
    label: &'static str,
    file: Option<PathBuf>,
    name: Option<String>,
    options: Vec<OsString>,
}

#[derive(Debug)]
pub struct Diff {
    pub data: DiffData,
    header: String,
    body: String,
    hints: Vec<Hint>,
    /// Printed after the hints.
    note: Option<String>,
    /// The first hint continues the output.
    is_truncated: bool,
    /// The part of a command that says what is compared.
    options: Vec<OsString>,
    revisions: Vec<OsString>,
    needs_separator: bool,
}

/// The `data` object when no single symbol was found.
#[derive(Debug, Serialize)]
pub struct Choices {
    pub path: String,
    /// Changed symbols that have the name.
    pub candidates: Vec<Touched>,
    /// Similar names, if none has it.
    pub suggestions: Vec<String>,
    /// Shows one of the candidates, or all symbols that changed.
    #[serde(skip)]
    command: Vec<OsString>,
}

#[derive(Debug)]
pub struct NotFound {
    pub error: Error,
    pub choices: Option<Box<Choices>>,
}

impl From<Error> for NotFound {
    fn from(error: Error) -> Self {
        Self {
            error,
            choices: None,
        }
    }
}

/// A file with what its patch says, read when it is needed.
#[derive(Default)]
struct Loaded {
    patch: Option<FilePatch>,
    outlines: Option<Outlines>,
}

struct Differ<'a> {
    query: &'a Query,
    config: &'a Config,
    resolved: Resolved,
    changes: Vec<Change>,
    loaded: Vec<Option<Loaded>>,
}

pub fn diff(query: &Query, config: &Config) -> Result<Diff, NotFound> {
    compare(query, config).map_err(|mut failed| {
        if failed.error.message.starts_with(STALE) {
            failed.error.message +=
                "; or compare what jj knows without that, with --ignore-working-copy";
        }
        failed
    })
}

fn compare(query: &Query, config: &Config) -> Result<Diff, NotFound> {
    let resolved = query.request.resolve()?;
    if query.col.is_some() && resolved.file.is_none() {
        return Err(usage("--col needs the file that holds the line").into());
    }
    let mut differ = Differ {
        query,
        config,
        resolved,
        changes: Vec::new(),
        loaded: Vec::new(),
    };
    let target = match &differ.resolved.file {
        Some(file) => Some(differ.resolved.places.rooted(file)?),
        None => None,
    };
    let Some(target) = target else {
        let changes = differ.resolved.source.list(None)?;
        differ.set(changes);
        return Ok(differ.several()?);
    };
    match differ.find(&target)? {
        Some(change) => {
            differ.set(vec![change]);
            match &differ.resolved.name {
                Some(name) => {
                    let name = name.clone();
                    differ.one_symbol(&name)
                }
                None if query.stat => Ok(differ.symbols()?),
                None => Ok(differ.one_file(None)?),
            }
        }
        None if differ.resolved.name.is_some() && !differ.changes.is_empty() => {
            Err(usage("a name can only be looked for in one file, not in a directory").into())
        }
        None if differ.changes.is_empty() => {
            differ.check_name()?;
            Ok(differ.several()?)
        }
        None => Ok(differ.several()?),
    }
}

impl Differ<'_> {
    fn set(&mut self, changes: Vec<Change>) {
        self.loaded = changes.iter().map(|_| None).collect();
        self.changes = changes;
    }

    /// The change of the file `target`. Otherwise the changes below it are set.
    fn find(&mut self, target: &Path) -> Result<Option<Change>, Error> {
        let changes = self.resolved.source.list(Some(target))?;
        let is_target = |change: &&Change| change.path == target || change.old_path == target;
        if let Some(change) = changes.iter().find(is_target) {
            // Seen alone, a renamed file is new, or gone.
            let may_be_renamed =
                matches!(change.status, Status::Added | Status::Deleted) && !change.is_untracked;
            if may_be_renamed {
                let all = self.resolved.source.list(None)?;
                let whole = all.iter().filter(|change| change.status == Status::Renamed);
                if let Some(renamed) = whole.clone().find(is_target) {
                    return Ok(Some(renamed.clone()));
                }
            }
            return Ok(Some(change.clone()));
        }
        let given = self.resolved.file.as_deref().unwrap_or(target);
        if changes.is_empty() && !exists(&self.resolved.places.on_disk(target)) {
            return Err(failure(format!(
                "'{}' has no changes and does not exist; {}",
                given.display(),
                self.resolved.revision_hint
            )));
        }
        self.set(changes);
        Ok(None)
    }

    /// In a file without changes, a name that nothing has is a mistake, such as
    /// a revision that only another repository knows.
    fn check_name(&self) -> Result<(), Error> {
        let (Some(file), Some(name)) = (&self.resolved.file, &self.resolved.name) else {
            return Ok(());
        };
        match symbol::symbol(file, name, None, self.config) {
            Err(failed) if failed.error.code == ErrorCode::NotFound => Err(Error::new(
                ErrorCode::NotFound,
                format!(
                    "'{}' has no changes, and no symbol '{name}'; {}",
                    file.display(),
                    self.resolved.revision_hint
                ),
            )),
            _ => Ok(()),
        }
    }

    /// Reads the patches of these files and finds their symbols.
    fn load(&mut self, range: std::ops::Range<usize>) -> Result<(), Error> {
        let missing: Vec<usize> = range
            .filter(|index| self.loaded[*index].is_none())
            .collect();
        let (mut sources, mut others) = (Vec::new(), Vec::new());
        for index in missing {
            let change = &self.changes[index];
            // Without changed lines, the patch says nothing new.
            if change.is_binary || change.counts == Some((0, 0)) {
                self.loaded[index] = Some(Loaded::default());
            } else if is_source(&change.path) && is_source(&change.old_path) {
                sources.push(index);
            } else {
                others.push(index);
            }
        }
        for (indices, context) in [(&sources, WHOLE_FILE), (&others, CONTEXT)] {
            if indices.is_empty() {
                continue;
            }
            let changes: Vec<&Change> = indices.iter().map(|index| &self.changes[*index]).collect();
            let mut patches = self.resolved.source.fetch(&changes, context)?;
            if context != WHOLE_FILE {
                self.settle_encodings(&changes, &mut patches)?;
            }
            for (index, patch) in indices.iter().zip(patches) {
                self.loaded[*index] = Some(Loaded {
                    patch,
                    outlines: None,
                });
            }
        }
        // Parsing takes most of the time.
        let next = AtomicUsize::new(0);
        let parse = |loaded: &[Option<Loaded>]| {
            let mut parsed = Vec::new();
            while let Some(index) = sources.get(next.fetch_add(1, Ordering::Relaxed)) {
                let patch = loaded[*index].as_ref().and_then(|file| file.patch.as_ref());
                let patch = patch.filter(|patch| !patch.is_binary);
                parsed.push((*index, patch.and_then(Outlines::of)));
            }
            parsed
        };
        let threads = thread::available_parallelism().map_or(1, usize::from);
        let threads = threads.min(sources.len());
        let loaded = &self.loaded[..];
        let parsed: Vec<_> = thread::scope(|scope| {
            let workers: Vec<_> = (1..threads)
                .map(|_| scope.spawn(|| parse(loaded)))
                .collect();
            let mut parsed = parse(loaded);
            for worker in workers {
                parsed.extend(worker.join().expect("parsing does not panic"));
            }
            parsed
        });
        for (index, outlines) in parsed {
            if let Some(file) = &mut self.loaded[index] {
                file.outlines = outlines;
            }
        }
        Ok(())
    }

    /// A few lines are not enough to tell a legacy encoding by. Files that are
    /// not UTF-8 are read whole.
    fn settle_encodings(
        &self,
        changes: &[&Change],
        patches: &mut [Option<FilePatch>],
    ) -> Result<(), Error> {
        let is_unsure = |patch: &Option<FilePatch>| {
            let sides = patch.iter().flat_map(|patch| [&patch.old, &patch.new]);
            sides.into_iter().any(|side| side.encoding.is_some())
        };
        let unsure: Vec<usize> = (0..changes.len())
            .filter(|index| !changes[*index].is_untracked && is_unsure(&patches[*index]))
            .collect();
        if !unsure.is_empty() {
            let again: Vec<&Change> = unsure.iter().map(|index| changes[*index]).collect();
            let whole = self.resolved.source.fetch(&again, WHOLE_FILE)?;
            for (index, patch) in unsure.into_iter().zip(whole) {
                patches[index] = patch;
            }
        }
        Ok(())
    }

    fn file(&self, index: usize) -> (&Change, Option<&FilePatch>, Option<&Outlines>) {
        let loaded = self.loaded[index].as_ref();
        (
            &self.changes[index],
            loaded.and_then(|file| file.patch.as_ref()),
            loaded.and_then(|file| file.outlines.as_ref()),
        )
    }

    /// The path of a file as the output and the commands name it.
    fn shown_path(&self, path: &Path) -> PathBuf {
        self.resolved.places.shown(path)
    }

    /// All files: whole if that fits, else an overview.
    fn several(&mut self) -> Result<Diff, Error> {
        let sums = self.sums();
        let lines = self.changes.iter().filter_map(|change| change.counts);
        let least: usize = lines
            .map(|(added, removed)| (added + removed).saturating_mul(MIN_LINE))
            .sum();
        let may_fit = least <= self.config.max_chars.get();
        if self.query.stat || self.query.skip > 0 || !may_fit {
            return self.overview(sums);
        }
        match self.whole(sums)? {
            Some(diff) => Ok(diff),
            None => self.overview(sums),
        }
    }

    /// Lines added and removed in tracked files, and the untracked files.
    fn sums(&self) -> Sums {
        let counts = self.changes.iter().filter_map(|change| change.counts);
        let (added, removed) = counts.fold((0, 0), |sum, count| (sum.0 + count.0, sum.1 + count.1));
        let untracked = self.changes.iter().filter(|change| change.is_untracked);
        Sums {
            added,
            removed,
            untracked: untracked.count(),
        }
    }

    fn data(&self, view: View, sums: Sums) -> DiffData {
        DiffData {
            vcs: self.resolved.source.name(),
            comparison: self.resolved.title.clone(),
            view,
            symbol: None,
            total_files: self.changes.len(),
            untracked_files: sums.untracked,
            added: sums.added,
            removed: sums.removed,
            skipped: self.query.skip,
            remaining: 0,
            files: Vec::new(),
            directories: Vec::new(),
        }
    }

    fn title(&self) -> String {
        elide_middle(&on_one_line(&self.resolved.title), MAX_HEADER_TITLE).into_owned()
    }

    fn result(self_: &Self, data: DiffData, header: String, body: String) -> Diff {
        Diff {
            data,
            header,
            body,
            hints: Vec::new(),
            note: None,
            is_truncated: false,
            options: self_.resolved.options.clone(),
            revisions: self_.resolved.revisions.clone(),
            needs_separator: self_.resolved.needs_separator,
        }
    }

    /// Every changed line, or `None` if that is more than the budget.
    fn whole(&mut self, sums: Sums) -> Result<Option<Diff>, Error> {
        let mut data = self.data(View::Lines, sums);
        let mut budget = Budget::new(self.config);
        let mut body = String::new();
        let mut cut = CutLines::default();
        let tracked = self.changes.len() - sums.untracked;
        self.load(0..tracked)?;
        for index in 0..self.changes.len() {
            self.load(index..index + 1)?;
            let (change, patch, outlines) = self.file(index);
            let mut file = self.file_data(index);
            let path = self.shown_path(&change.path);
            let mut cells = vec![label(&path)];
            cells.extend(counts(&file));
            cells.extend(self.notes(index));
            let line = cells.join(" | ");
            if budget.admit_chars(line.chars().count(), 0).is_none() {
                return Ok(None);
            }
            body += &line;
            body.push('\n');
            if let Some(patch) = patch {
                let selected = lines::select(patch, CONTEXT, |_| true);
                let page = lines::page(patch, outlines, &selected, 0, &mut budget, self.config);
                if page.shown < selected.len() {
                    return Ok(None);
                }
                lines::push(&mut body, &page.hunks);
                cut.add(&path, &page.long);
                file.hunks = Some(page.hunks);
            }
            data.files.push(file);
        }
        // Untracked files have been read as well by now.
        data.added = data.files.iter().filter_map(|file| file.added).sum();
        data.removed = data.files.iter().filter_map(|file| file.removed).sum();
        let files = match self.changes.len() {
            0 => "no changes".to_owned(),
            count => format!(
                "{}, +{} -{}",
                plural(count, "file"),
                data.added,
                data.removed
            ),
        };
        let header = format!(
            "{} | {files}{}\n",
            self.title(),
            truncation_note(cut.first.is_some())
        );
        let mut diff = Self::result(self, data, header, body);
        cut.finish(&mut diff);
        Ok(Some(diff))
    }

    /// One line for each file, with the names of what changed in it.
    fn overview(&mut self, sums: Sums) -> Result<Diff, Error> {
        let (skip, total) = (self.query.skip, self.changes.len());
        if skip > 0 && skip >= total {
            return Err(usage(format!(
                "cannot skip {skip}: the change has {}",
                plural(total, "file")
            )));
        }
        let mut data = self.data(View::Overview, sums);
        let mut budget = Budget::new(self.config);
        let mut body = String::new();
        let mut example: Option<(PathBuf, Option<String>)> = None;
        let mut read = skip;
        'files: while read < total {
            let group = read..total.min(read + FILES_AT_ONCE);
            self.load(group.clone())?;
            read = group.end;
            for index in group {
                let (change, patch, outlines) = self.file(index);
                let mut file = self.file_data(index);
                let path = self.shown_path(&change.path);
                let mut cells = vec![format!("{:>12}", counts(&file).unwrap_or_default())];
                cells.push(label(&path));
                cells.extend(self.notes(index));
                let mut prefix = cells.join(" | ");
                let touched = patch.zip(outlines).map(|(patch, outlines)| {
                    let (touched, _) = outlines.touched(patch);
                    touched
                });
                let touched = touched.unwrap_or_default();
                let is_whole = matches!(change.status, Status::Added | Status::Deleted);
                let names: Vec<String> = touched
                    .iter()
                    .map(|touched| match touched.change {
                        Fate::Added if !is_whole => format!("+{}", touched.name),
                        Fate::Removed if !is_whole => format!("-{}", touched.name),
                        _ => touched.name.clone(),
                    })
                    .collect();
                let (names, more) = fit_names(&names, self.config.max_line_len.get());
                if !names.is_empty() {
                    prefix += " | ";
                }
                let cell = names.join(", ");
                let more_note = match more {
                    0 => String::new(),
                    _ => format!(", and {more} more"),
                };
                let chars = prefix.chars().count() + more_note.len();
                let Some(admitted) = budget.admit(chars, &cell) else {
                    break 'files;
                };
                body += &format!("{prefix}{admitted}{more_note}\n");
                if example.as_ref().is_none_or(|(_, name)| name.is_none())
                    && !file.untracked
                    && (example.is_none() || !touched.is_empty())
                {
                    let name = touched.first().filter(|_| !is_whole);
                    example = Some((path, name.map(|touched| touched.name.clone())));
                }
                if outlines.is_some() {
                    let mut touched = touched;
                    touched.truncate(names.len());
                    file.symbols = Some(touched);
                    file.more_symbols = more;
                }
                data.files.push(file);
            }
        }
        let shown = skip + data.files.len();
        data.remaining = total - shown;
        if shown < total {
            data.directories = directories(&self.changes);
            for directory in &mut data.directories {
                let path = self.shown_path(Path::new(&directory.path));
                directory.path = path.to_string_lossy().into_owned();
            }
        }
        let note = directories_note(&data.directories);
        let range = match data.files.len() {
            0 => "no changes".to_owned(),
            _ => format!("files {}-{shown} of {total}{}", skip + 1, sums.note()),
        };
        let header = format!(
            "{} | {range} | overview{}\n",
            self.title(),
            truncation_note(shown < total)
        );
        let mut diff = Self::result(self, data, header, body);
        diff.note = note;
        if shown < total {
            diff.is_truncated = true;
            diff.hints.push(Hint {
                label: "next",
                file: self.resolved.file.clone(),
                name: None,
                options: self.stat_and_skip(shown),
            });
        }
        let hint = |label, file: &PathBuf, name| Hint {
            label,
            file: Some(file.clone()),
            name,
            options: Vec::new(),
        };
        if let Some((file, name)) = &example {
            diff.needs_separator |= self.resolved.is_like_revision(file)?;
            diff.hints.push(hint("one file", file, None));
            if name.is_some() {
                diff.hints.push(hint("one symbol", file, name.clone()));
            }
        }
        Ok(diff)
    }

    fn stat_and_skip(&self, skip: usize) -> Vec<OsString> {
        let mut options: Vec<OsString> = Vec::new();
        if self.query.stat {
            options.push("--stat".into());
        }
        options.extend(["--skip".into(), skip.to_string().into()]);
        options
    }

    /// The symbols that changed in the one file.
    fn symbols(&mut self) -> Result<Diff, Error> {
        self.load(0..1)?;
        let (change, patch, outlines) = self.file(0);
        let (Some(patch), Some(outlines)) = (patch, outlines) else {
            Language::with_symbols(&change.path)?;
            return self.one_file(None);
        };
        let (touched, outside) = outlines.touched(patch);
        let (skip, total) = (self.query.skip, touched.len());
        if skip > 0 && skip >= total {
            return Err(usage(format!(
                "cannot skip {skip}: {} changed",
                plural(total, "symbol")
            )));
        }
        let mut data = self.data(View::Symbols, self.sums());
        let mut budget = Budget::new(self.config);
        let mut body = String::new();
        let mut shown = Vec::new();
        for symbol in touched.iter().skip(skip) {
            let line = symbol_line(symbol);
            if budget.admit_chars(line.chars().count(), 0).is_none() {
                break;
            }
            body += &line;
            body.push('\n');
            shown.push(symbol.clone());
        }
        let last = skip + shown.len();
        if last == total && outside != (0, 0) {
            let counts = format!("+{} -{}", outside.0, outside.1);
            body += &format!("{counts:>12} | {:>13} | outside of symbols\n", "");
        }
        let range = match shown.len() {
            0 => "no symbols".to_owned(),
            _ => format!("symbols {}-{last} of {total}", skip + 1),
        };
        let mut file = self.file_data(0);
        let mut cells = vec![header_path(&file.path)];
        cells.extend(counts(&file));
        cells.extend(
            self.notes(0)
                .map(|notes| elide_middle(&notes, MAX_NOTE).into_owned()),
        );
        cells.extend([self.title(), range]);
        let header = cells.join(" | ") + truncation_note(last < total) + "\n";
        data.remaining = total - last;
        let first = shown.first().map(|symbol| symbol.name.clone());
        file.symbols = Some(shown);
        data.files.push(file);
        let path = self.shown_path(&change.path);
        let mut diff = Self::result(self, data, header, body);
        if last < total {
            diff.is_truncated = true;
            diff.hints.push(Hint {
                label: "next",
                file: Some(path.clone()),
                name: None,
                options: self.stat_and_skip(last),
            });
        }
        if first.is_some() {
            diff.hints.push(Hint {
                label: "one symbol",
                file: Some(path),
                name: first,
                options: Vec::new(),
            });
        }
        Ok(diff)
    }

    /// The changed lines of the one file, or of one symbol in it.
    fn one_file(&mut self, symbol: Option<Touched>) -> Result<Diff, Error> {
        self.load(0..1)?;
        let query = self.query;
        let (change, patch, outlines) = self.file(0);
        let empty = FilePatch::default();
        let has_patch = patch.is_some();
        let patch = patch.unwrap_or(&empty);
        let is_wanted = |row: &patch::Row| match (&symbol, outlines) {
            (Some(symbol), Some(outlines)) => outlines.holds(&symbol.name, row),
            _ => true,
        };
        let selected: Vec<Selected> = lines::select(patch, CONTEXT, is_wanted);
        let (skip, total) = (query.skip, selected.len());
        if skip > 0 && skip >= total {
            return Err(usage(format!(
                "cannot skip {skip}: the diff has {}",
                plural(total, "line")
            )));
        }
        let mut data = self.data(View::Lines, self.sums());
        let mut cells = vec![header_path(
            &self.shown_path(&change.path).to_string_lossy(),
        )];
        let mut file = self.file_data(0);
        match &symbol {
            Some(symbol) => {
                let name = elide_middle(&symbol.name, MAX_HEADER_NAME);
                cells.push(format!("{} {name}", symbol.kind.name()));
                cells.push(format!("+{} -{}", symbol.added, symbol.removed));
            }
            None => cells.extend(counts(&file)),
        }
        cells.extend(
            self.notes(0)
                .map(|notes| elide_middle(&notes, MAX_NOTE).into_owned()),
        );
        cells.push(self.title());

        let mut body = String::new();
        let mut page = match query.col {
            None => {
                let mut budget = Budget::new(self.config);
                lines::page(patch, outlines, &selected, skip, &mut budget, self.config)
            }
            Some(col) => lines::rest_of_line(patch, outlines, &selected, skip, col, self.config)?,
        };
        if let Some(symbol) = &symbol {
            for hunk in &mut page.hunks {
                hunk.forget_name(&symbol.name);
            }
        }
        let last = skip + page.shown;
        let is_stopped = query.col.is_none() && last < total;
        let is_truncated = is_stopped || page.long.first.is_some();
        match (page.columns, page.shown) {
            (Some((first, end, of)), _) => {
                cells.push(format!(
                    "line {} of {total}, columns {first}-{end} of {of}",
                    skip + 1
                ));
            }
            (None, shown) if shown == total => {}
            (None, _) => cells.push(format!("lines {}-{last} of {total}", skip + 1)),
        }
        let header = cells.join(" | ") + truncation_note(is_truncated) + "\n";
        lines::push(&mut body, &page.hunks);
        data.remaining = total - last;
        let path = self.shown_path(&change.path);
        let may_list_symbols = symbol.is_none() && outlines.is_some();
        file.hunks = has_patch.then(|| std::mem::take(&mut page.hunks));
        data.files.push(file);
        let name = symbol.as_ref().map(|_| self.resolved.name.clone());
        let name = name.flatten();
        data.symbol = symbol;

        let is_unread = change.is_untracked
            && !has_patch
            && self.resolved.places.on_disk(&change.path).is_file();
        let mut diff = Self::result(self, data, header, body);
        diff.is_truncated = is_truncated;
        if is_stopped {
            diff.hints.push(Hint {
                label: "next",
                file: Some(path.clone()),
                name: name.clone(),
                options: vec!["--skip".into(), last.to_string().into()],
            });
        }
        if let Some((line, col)) = page.long.first {
            diff.hints.push(Hint {
                label: if is_stopped { "rest of line" } else { "next" },
                file: Some(path.clone()),
                name,
                options: vec![
                    "--skip".into(),
                    line.to_string().into(),
                    "--col".into(),
                    col.to_string().into(),
                ],
            });
            diff.note = page.long.others_note();
        }
        if is_stopped && may_list_symbols {
            diff.hints.push(Hint {
                label: "symbols",
                file: Some(path.clone()),
                name: None,
                options: vec!["--stat".into()],
            });
        }
        if is_unread && let Some(command) = command_line(&crate::resume::read_args(&path)) {
            diff.note = Some(format!("read it with: {command}"));
        }
        Ok(diff)
    }

    fn one_symbol(&mut self, name: &str) -> Result<Diff, NotFound> {
        self.load(0..1)?;
        let (change, patch, outlines) = self.file(0);
        let path = self.shown_path(&change.path);
        let shown = path.to_string_lossy().into_owned();
        let (Some(patch), Some(outlines)) = (patch, outlines) else {
            Language::with_symbols(&change.path)?;
            // Without changed lines there is nothing to look into.
            self.resolved.name = None;
            return Ok(self.one_file(None)?);
        };
        let language = Language::with_symbols(&change.path)?;
        let wanted = Name::new(name, language);
        let names = |is_wanted: fn(&Symbol) -> bool| {
            let names = outlines.names(is_wanted).into_iter();
            wanted.among(names, |name| name)
        };
        let mut names_found = names(|symbol| !is_part(symbol));
        if names_found.is_empty() {
            names_found = names(is_part);
        }
        let names = names_found;
        // The constructor of a class goes along with the class.
        let outermost = names.iter().filter(|name| {
            !names
                .iter()
                .any(|other| other != *name && outlines.is_inside(name, other))
        });
        let summaries: Vec<Touched> = outermost
            .filter_map(|name| outlines.summary(name, patch))
            .collect();
        let changed: Vec<&Touched> = summaries
            .iter()
            .filter(|symbol| symbol.added + symbol.removed > 0)
            .collect();
        let command = |name: Option<&str>, stat: bool| {
            let options = if stat { vec!["--stat".into()] } else { vec![] };
            let hint = Hint {
                label: "",
                file: Some(path.clone()),
                name: name.map(str::to_owned),
                options,
            };
            let resolved = &self.resolved;
            hint.args(
                &resolved.options,
                &resolved.revisions,
                resolved.needs_separator,
            )
        };
        if names.is_empty() {
            let (touched, _) = outlines.touched(patch);
            let all = outlines.names(|symbol| !is_part(symbol));
            let touched = touched.iter().map(|symbol| symbol.name.as_str());
            let mut similar = similar::closest_names(wanted.last(), touched, MAX_SUGGESTIONS);
            for name in similar::closest_names(wanted.last(), all, MAX_SUGGESTIONS) {
                if similar.len() < MAX_SUGGESTIONS && !similar.contains(&name) {
                    similar.push(name);
                }
            }
            let suggestions = similar.into_iter().map(str::to_owned).collect();
            return Err(NotFound {
                error: Error::new(
                    ErrorCode::NotFound,
                    format!("no symbol '{name}' in '{shown}', before or after the change"),
                ),
                choices: Some(Box::new(Choices {
                    path: shown,
                    candidates: Vec::new(),
                    suggestions,
                    command: command(None, true),
                })),
            });
        }
        if changed.len() > 1 {
            let first = format!("::{}", changed[0].name);
            return Err(NotFound {
                error: Error::new(
                    ErrorCode::Ambiguous,
                    format!(
                        "'{name}' is the name of {} that changed in '{shown}'",
                        plural(changed.len(), "symbol")
                    ),
                ),
                choices: Some(Box::new(Choices {
                    path: shown,
                    candidates: changed.into_iter().cloned().collect(),
                    suggestions: Vec::new(),
                    command: command(Some(&first), false),
                })),
            });
        }
        let symbol = changed.first().copied().or(summaries.first()).cloned();
        Ok(self.one_file(symbol)?)
    }

    fn file_data(&self, index: usize) -> FileData {
        let (change, patch, outlines) = self.file(index);
        let mode = |mode: u32| (mode != 0).then(|| format!("{mode:06o}"));
        let is_binary = change.is_binary || patch.is_some_and(|patch| patch.is_binary);
        let counts = change.counts.or_else(|| {
            let patch = patch.filter(|_| !is_binary)?;
            Some((patch.count(Op::Added), patch.count(Op::Removed)))
        });
        let is_moved = change.old_path != change.path;
        let text = |path: &Path| self.shown_path(path).to_string_lossy().into_owned();
        FileData {
            path: text(&change.path),
            old_path: is_moved.then(|| text(&change.old_path)),
            status: change.status.name(),
            untracked: change.is_untracked,
            conflict: change.is_conflict,
            binary: is_binary,
            old_mode: mode(change.old_mode),
            new_mode: mode(match patch {
                Some(patch) if change.is_untracked => patch.new_mode,
                _ => change.new_mode,
            }),
            added: counts.map(|counts| counts.0),
            removed: counts.map(|counts| counts.1),
            partial: outlines.is_some_and(Outlines::is_partial),
            symbols: None,
            more_symbols: 0,
            hunks: None,
        }
    }

    /// What is special about a file, in a few words.
    fn notes(&self, index: usize) -> Option<String> {
        let (change, patch, outlines) = self.file(index);
        let mut notes: Vec<String> = Vec::new();
        let old_path = || label(&self.shown_path(&change.old_path));
        match change.status {
            Status::Added if change.is_untracked => notes.push("new, untracked".to_owned()),
            Status::Added => notes.push("new".to_owned()),
            Status::Deleted => notes.push("deleted".to_owned()),
            Status::Renamed => notes.push(format!("renamed from {}", old_path())),
            Status::Copied => notes.push(format!("copied from {}", old_path())),
            Status::Modified => {}
        }
        if change.is_conflict {
            notes.push("conflict".to_owned());
        }
        let new_mode = match patch {
            Some(patch) if change.is_untracked => patch.new_mode,
            _ => change.new_mode,
        };
        notes.extend(mode_note(change.old_mode, new_mode));
        if change.is_binary || patch.is_some_and(|patch| patch.is_binary) {
            notes.push("binary".to_owned());
        } else if patch.is_none() && change.is_untracked {
            let on_disk = self.resolved.places.on_disk(&change.path);
            notes.push(if on_disk.is_dir() {
                "a repository of its own".to_owned()
            } else {
                "not read: over 10 MB, or unreadable".to_owned()
            });
        }
        if let Some(patch) = patch {
            let sides = [&patch.old, &patch.new].map(|side| {
                side.encoding.map(|encoding| {
                    encoding_note(&encoding.name(), encoding.is_guessed(), side.replacements)
                })
            });
            match sides {
                [None, None] => {}
                [Some(old), Some(new)] if old == new => notes.push(new),
                // A new or deleted file has only one side.
                [side, None] if patch.new.text.is_empty() => notes.extend(side),
                [None, side] if patch.old.text.is_empty() => notes.extend(side),
                [old, new] => {
                    let name = |side: Option<String>| side.unwrap_or_else(|| "utf-8".to_owned());
                    notes.push(format!("{} to {}", name(old), name(new)));
                }
            }
            notes.extend(lines::line_break_note(patch).map(str::to_owned));
        }
        if outlines.is_some_and(Outlines::is_partial) {
            notes.push("partial".to_owned());
        }
        (!notes.is_empty()).then(|| notes.join(", "))
    }
}

/// Sums over the tracked files, for headers.
#[derive(Debug, Clone, Copy)]
struct Sums {
    added: usize,
    removed: usize,
    untracked: usize,
}

impl Sums {
    fn note(self) -> String {
        let sums = format!(", +{} -{}", self.added, self.removed);
        match self.untracked {
            0 => sums,
            count => format!("{sums} without the {count} untracked"),
        }
    }
}

/// The first line that was cut, over all files, and the number of others.
#[derive(Default)]
struct CutLines {
    first: Option<(PathBuf, usize, usize)>,
    others: usize,
}

impl CutLines {
    fn add(&mut self, path: &Path, long: &LongLines) {
        let Some((line, col)) = long.first else {
            return;
        };
        if self.first.is_none() {
            self.first = Some((path.to_owned(), line, col));
            self.others += long.others;
        } else {
            self.others += long.others + 1;
        }
    }

    fn finish(self, diff: &mut Diff) {
        let Some((path, line, col)) = self.first else {
            return;
        };
        diff.is_truncated = true;
        diff.hints.push(Hint {
            label: "next",
            file: Some(path),
            name: None,
            options: vec![
                "--skip".into(),
                line.to_string().into(),
                "--col".into(),
                col.to_string().into(),
            ],
        });
        let long = LongLines {
            first: Some((line, col)),
            others: self.others,
        };
        diff.note = long.others_note();
    }
}

fn counts(file: &FileData) -> Option<String> {
    let (added, removed) = file.added.zip(file.removed)?;
    Some(format!("+{added} -{removed}"))
}

/// A path as it is, unless it would break the line.
fn label(path: &Path) -> String {
    match path.to_str() {
        Some(text) if !text.contains(char::is_control) => text.to_owned(),
        _ => shell_word(path.as_os_str()),
    }
}

/// How the type or the permissions of a file changed.
fn mode_note(old: u32, new: u32) -> Option<String> {
    let kind = |mode: u32| match mode & 0o170_000 {
        0o120_000 => "symbolic link",
        // jj shows a submodule as a directory.
        MODE_SUBMODULE | 0o040_000 => "submodule",
        _ => "file",
    };
    let known = |mode| (mode != 0).then(|| kind(mode));
    match (known(old), known(new)) {
        (Some(old), Some(new)) if old != new => Some(format!("{old} to {new}")),
        (Some("file"), Some("file")) if old != new => {
            Some(format!("mode {:o} to {:o}", old & 0o777, new & 0o777))
        }
        (Some(kind), _) | (None, Some(kind)) if kind != "file" => Some(kind.to_owned()),
        _ => None,
    }
}

/// As many names as fit into a line, and the number of the others.
fn fit_names(names: &[String], max_chars: usize) -> (Vec<&str>, usize) {
    let mut used = 0;
    let mut fitted = Vec::new();
    for name in names {
        used += name.chars().count() + 2;
        if used > max_chars && !fitted.is_empty() {
            break;
        }
        fitted.push(name.as_str());
    }
    let more = names.len() - fitted.len();
    (fitted, more)
}

/// The directories that part the changed files, the one with most files first.
fn directories(changes: &[Change]) -> Vec<Directory> {
    let parents = changes.iter().filter_map(|change| change.path.parent());
    let common = parents.reduce(|common, parent| {
        let shared = common.ancestors().find(|dir| parent.starts_with(dir));
        shared.unwrap_or(Path::new(""))
    });
    let common = common.unwrap_or(Path::new(""));
    let mut files: BTreeMap<PathBuf, usize> = BTreeMap::new();
    for change in changes {
        let below = change.path.strip_prefix(common).unwrap_or(&change.path);
        let mut parts = below.components();
        if let (Some(first), Some(_)) = (parts.next(), parts.next()) {
            *files.entry(common.join(first)).or_default() += 1;
        }
    }
    let mut directories: Vec<Directory> = files
        .into_iter()
        .map(|(path, files)| Directory {
            path: path.to_string_lossy().into_owned(),
            files,
        })
        .collect();
    directories.sort_by_key(|directory| std::cmp::Reverse(directory.files));
    directories.truncate(MAX_DIRECTORIES);
    directories
}

fn directories_note(directories: &[Directory]) -> Option<String> {
    let names: Vec<String> = directories
        .iter()
        .map(|directory| {
            let path = label(Path::new(&directory.path));
            format!("{path} ({})", plural(directory.files, "file"))
        })
        .collect();
    let (names, _) = fit_names(&names, MAX_NOTE);
    (!names.is_empty()).then(|| format!("most in: {}", names.join(", ")))
}

/// `  +12 -3 |       100-150 | method Reader::open`
fn symbol_line(symbol: &Touched) -> String {
    let counts = format!("+{} -{}", symbol.added, symbol.removed);
    let (label, lines) = match (symbol.change, &symbol.old, &symbol.new) {
        (Fate::Added, _, Some(lines)) => ("new ", format!("{}-{}", lines.start, lines.end)),
        (_, _, Some(lines)) => ("", format!("{}-{}", lines.start, lines.end)),
        (_, Some(lines), None) => ("removed ", format!("old {}-{}", lines.start, lines.end)),
        (_, None, None) => ("", String::new()),
    };
    let name = elide_middle(&symbol.name, 200);
    format!(
        "{counts:>12} | {lines:>13} | {label}{} {name}",
        symbol.kind.name()
    )
}

impl Hint {
    /// The whole command, starting with `ard`.
    fn args(
        &self,
        options: &[OsString],
        revisions: &[OsString],
        needs_separator: bool,
    ) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec!["ard".into(), "diff".into()];
        args.extend(revisions.iter().chain(options).cloned());
        args.extend(self.options.iter().cloned());
        if let Some(file) = &self.file {
            if needs_separator {
                args.push("--".into());
            }
            args.push(match needs_separator {
                true => file.into(),
                false => operand(file),
            });
        }
        args.extend(self.name.iter().map(OsString::from));
        args
    }
}

impl Diff {
    fn command(&self, hint: &Hint, limits: &Overrides) -> Vec<OsString> {
        let mut options = self.options.clone();
        let mut limit = |name: &str, value: Option<std::num::NonZeroUsize>| {
            if let Some(value) = value {
                options.extend([name.into(), value.to_string().into()]);
            }
        };
        limit("--max-chars", limits.max_chars);
        if !hint.options.iter().any(|option| option == "--col") {
            limit("--max-line-len", limits.max_line_len);
        }
        hint.args(&options, &self.revisions, self.needs_separator)
    }

    pub fn to_text(&self, limits: &Overrides) -> String {
        let mut out = self.header.clone() + &self.body;
        for hint in &self.hints {
            if let Some(command) = command_line(&self.command(hint, limits)) {
                out += &format!("{}: {command}\n", hint.label);
            }
        }
        if let Some(note) = &self.note {
            out += note;
            out.push('\n');
        }
        out
    }

    pub fn to_envelope(self, limits: &Overrides) -> Envelope<DiffData> {
        let next = self.hints.first().filter(|_| self.is_truncated);
        let next = next.map(|hint| self.command(hint, limits));
        let envelope = Envelope::success("diff", self.data);
        match next {
            Some(args) => envelope.truncated(json_args(&args)),
            None => envelope,
        }
    }
}

impl NotFound {
    /// What follows the error message in text output.
    pub fn to_text(&self) -> String {
        let mut out = format!("error: {}\n", self.error);
        let Some(choices) = &self.choices else {
            return out;
        };
        for symbol in &choices.candidates {
            out += &symbol_line(symbol);
            out.push('\n');
        }
        if !choices.suggestions.is_empty() {
            out += &format!("similar: {}\n", choices.suggestions.join(", "));
        }
        let label = match choices.candidates.is_empty() {
            true => "all changed symbols",
            false => "select one",
        };
        if let Some(command) = command_line(&choices.command) {
            out += &format!("{label}: {command}\n");
        }
        out
    }

    pub fn to_envelope(self) -> Option<Envelope<Choices>> {
        let choices = self.choices?;
        Some(Envelope::failure_with("diff", self.error, *choices))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_are_put_into_words() {
        let note = |old, new| mode_note(old, new).unwrap_or_default();
        assert_eq!(note(0o100644, 0o100644), "");
        assert_eq!(note(0, 0o100644), "");
        assert_eq!(note(0o100644, 0o100755), "mode 644 to 755");
        assert_eq!(note(0o100644, 0o120000), "file to symbolic link");
        assert_eq!(note(0, 0o120000), "symbolic link");
        assert_eq!(note(0o160000, 0o160000), "submodule");
        assert_eq!(note(0, 0o040000), "submodule");
    }

    #[test]
    fn directories_start_where_the_paths_part() {
        let change = |path: &str| Change {
            status: Status::Modified,
            path: path.into(),
            old_path: path.into(),
            old_mode: 0,
            new_mode: 0,
            counts: None,
            is_binary: false,
            is_conflict: false,
            is_untracked: false,
        };
        let of = |paths: &[&str]| {
            let changes: Vec<Change> = paths.iter().map(|path| change(path)).collect();
            let note = directories_note(&directories(&changes));
            note.unwrap_or_default().replace('\\', "/")
        };
        assert_eq!(
            of(&["src/a/x", "src/b/x", "src/b/c/y", "src/z"]),
            "most in: src/b (2 files), src/a (1 file)"
        );
        assert_eq!(
            of(&["src/a", "tests/a"]),
            "most in: src (1 file), tests (1 file)"
        );
        assert_eq!(of(&["src/a", "src/b"]), "");
        assert_eq!(of(&[]), "");
    }

    #[test]
    fn a_line_holds_whole_names() {
        let names = ["first", "second", "third"].map(str::to_owned);
        assert_eq!(
            fit_names(&names, 100),
            (vec!["first", "second", "third"], 0)
        );
        assert_eq!(fit_names(&names, 15), (vec!["first", "second"], 1));
        assert_eq!(fit_names(&names, 1), (vec!["first"], 2));
        assert_eq!(fit_names(&[], 1), (vec![], 0));
    }
}
