//! Conclusions that an agent has drawn from code, and whether the code is still the
//! same.
//!
//! A note is about a symbol, a section or some lines. With it, `ard` keeps that text,
//! and compares it whenever the note is listed. This only tells whether the text is
//! the same, not whether the conclusion holds: what the code calls can change.

mod compare;
mod output;
mod place;
mod secret;
mod snapshot;
mod store;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::errors::Lines;
use crate::files::in_parallel;
use crate::model::{Error, ErrorCode};
use crate::names;
use crate::places::Place;
use crate::reader::{Span, cannot_read, on_one_line, plural};
use crate::resume::operand;
use crate::session::Session;
use crate::symbol::{NotFound, pick};
use snapshot::{Found, Snapshot, Source, State, Target};
use store::Store;

pub use output::{Added, Comparison, List, Removed};

/// Characters of a conclusion. What is longer is no conclusion.
const MAX_TEXT: usize = 300;
/// Bytes of standard input.
pub const MAX_INPUT: u64 = 10 * 1024 * 1024;
/// Seconds that a note is kept after it was last written.
const KEPT: u64 = 30 * 24 * 60 * 60;
/// Of the files that hold notes.
const FORMAT: u32 = 1;

/// A note as it is kept.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Note {
    schema: u32,
    /// `n12`. No two notes of a user have the same.
    id: String,
    session: String,
    text: String,
    /// Times are in seconds since 1970.
    created: u64,
    updated: u64,
    expires: u64,
    /// The top directory of the repository, and the path from there, with `/`.
    root: String,
    path: String,
    /// The same for all worktrees of the repository.
    repository: Option<String>,
    snapshot: Snapshot,
}

/// A note with what has become of its text.
#[derive(Debug)]
struct Checked {
    note: Note,
    /// Where the file was looked for.
    root: PathBuf,
    found: Found,
}

/// What to write down.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    /// A file, which can have lines, as in `src/a.rs:40-80`. Only a note that takes
    /// the place of another one can go without.
    pub path: Option<String>,
    /// Name of a symbol or a section.
    pub symbol: Option<String>,
    /// Of several symbols with the name, the innermost one that holds this line.
    pub line: Option<usize>,
    /// Lines, instead of a name.
    pub start: Option<usize>,
    pub end: Option<usize>,
    pub text: String,
    /// The note that this one takes the place of.
    pub replace: Option<String>,
}

fn usage(message: impl Into<String>) -> Error {
    Error::new(ErrorCode::Usage, message)
}

impl Item {
    /// Takes `FILE NAME TEXT`, `FILE:LINES TEXT`, and just `TEXT` for a note that is
    /// to be replaced.
    pub fn parse(args: &[OsString], replace: Option<&str>) -> Result<Self, Error> {
        let args: Option<Vec<&str>> = args.iter().map(|arg| arg.to_str()).collect();
        let args = args.ok_or_else(|| usage("an argument is no plain text"))?;
        let (path, symbol, text) = match args[..] {
            [text] if replace.is_some() => (None, None, text),
            [path, text] => (Some(path), None, text),
            [path, symbol, text] => (Some(path), Some(symbol), text),
            _ => {
                return Err(usage(
                    "a note needs a place and one text in quotes, as in 'ard note add src/a.rs \
                     open_file \"TEXT\"' or 'ard note add src/a.rs:40-80 \"TEXT\"'",
                ));
            }
        };
        Ok(Self {
            path: path.map(str::to_owned),
            symbol: symbol.map(str::to_owned),
            text: text.to_owned(),
            replace: replace.map(str::to_owned),
            ..Self::default()
        })
    }

    /// One item for each line of JSON.
    pub fn parse_lines(text: &str) -> Result<Vec<(usize, Self)>, Error> {
        let lines = text.lines().enumerate();
        let lines = lines.filter(|(_, line)| !line.trim().is_empty());
        let items = lines.map(|(index, line)| {
            let n = index + 1;
            let item = serde_json::from_str(line).map_err(|error| {
                usage(format!(
                    "line {n} is no note: {error}; each line is an object such as {{\"path\":\
                     \"src/a.rs\",\"symbol\":\"open_file\",\"text\":\"...\"}}"
                ))
            })?;
            Ok((n, item))
        });
        let items: Vec<(usize, Self)> = items.collect::<Result<_, Error>>()?;
        match items.is_empty() {
            true => Err(usage("standard input has no notes")),
            false => Ok(items),
        }
    }

    fn checked_text(&self) -> Result<String, Error> {
        let text = self.text.trim();
        match text.chars().count() {
            0 => Err(usage("the text of the note is empty")),
            count if count > MAX_TEXT => Err(usage(format!(
                "the text has {count} characters, and a note takes {MAX_TEXT}; make it shorter, \
                 or two notes of it"
            ))),
            _ => Ok(text.to_owned()),
        }
    }
}

/// The number of a note, which can be given as `n12` or `12`.
fn id_of(text: &str) -> Result<String, Error> {
    let number = text.strip_prefix('n').unwrap_or(text);
    let is_number = !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit());
    match number.parse::<u64>() {
        Ok(number) if is_number => Ok(format!("n{number}")),
        _ => Err(usage(format!(
            "'{}' is no number of a note, such as n12",
            on_one_line(text)
        ))),
    }
}

/// Writes a note down.
pub fn add(item: &Item, session: Option<&str>, config: &Config) -> Result<Added, NotFound> {
    add_all(&[(None, item)], session, config)
}

/// Writes several notes down, each from a line of the input, or none if there is
/// something wrong with one of them.
pub fn add_lines(
    items: &[(usize, Item)],
    session: Option<&str>,
    config: &Config,
) -> Result<Added, Error> {
    let items: Vec<_> = items.iter().map(|(n, item)| (Some(*n), item)).collect();
    add_all(&items, session, config).map_err(|NotFound { mut error, .. }| {
        if error.code == ErrorCode::Ambiguous {
            error.message += "; add \"line\" with a line of the one that is meant";
        }
        error
    })
}

fn add_all(
    items: &[(Option<usize>, &Item)],
    given: Option<&str>,
    config: &Config,
) -> Result<Added, NotFound> {
    let session = Session::of_caller(given)?;
    let store = Store::open()?;
    let mut files = HashMap::new();
    let mut drafts = Vec::new();
    for (line, item) in items {
        let draft = draft(item, &session, &store, &mut files, config);
        drafts.push(draft.map_err(|mut not_found| {
            if let Some(n) = line {
                let message = &mut not_found.error.message;
                *message = format!("line {n}, so nothing was noted: {message}");
            }
            let session = given.iter().flat_map(|id| ["--session", id]);
            not_found.with_rest(session)
        })?);
    }
    let ids: Vec<&String> = drafts.iter().filter_map(|(old, _)| old.as_ref()).collect();
    if ids.iter().collect::<HashSet<_>>().len() < ids.len() {
        return Err(usage("two of the notes replace the same one").into());
    }
    let locked = store.lock()?;
    for id in &ids {
        // Somebody else could have removed it since then.
        own(&store, id, &session.id)?;
    }
    let mut next = match drafts.len() - ids.len() {
        0 => 0,
        count => locked.take_numbers(count as u64)?,
    };
    let mut notes = Vec::new();
    for (old, mut note) in drafts {
        if old.is_none() {
            note.id = format!("n{next}");
            next += 1;
        }
        locked.write(&note)?;
        notes.push(note);
    }
    drop(locked);
    let notes = notes.into_iter().map(|note| Checked {
        found: Found {
            state: State::Same,
            now: Some(Lines {
                start: note.snapshot.start,
                end: note.snapshot.end,
            }),
            reason: None,
        },
        root: note.root.clone().into(),
        note,
    });
    Ok(Added {
        notes: notes.collect(),
        session,
    })
}

/// The note as it is to be written, and the number of the one that it replaces.
fn draft(
    item: &Item,
    session: &Session,
    store: &Store,
    files: &mut HashMap<PathBuf, Source>,
    config: &Config,
) -> Result<(Option<String>, Note), NotFound> {
    let text = item.checked_text()?;
    let old = match &item.replace {
        Some(id) => Some(own(store, &id_of(id)?, &session.id)?),
        None => None,
    };
    let now = store::now();
    let (root, path, snapshot) = match (&item.path, &old) {
        (Some(path), _) => new_place(item, path, files, config)?,
        (None, Some(old)) => {
            let given = [item.line, item.start, item.end];
            if item.symbol.is_some() || given.iter().any(Option::is_some) {
                return Err(usage("a new place needs the file, too").into());
            }
            let (root, path) = (PathBuf::from(&old.root), PathBuf::from(&old.path));
            let snapshot = same_place(old)?;
            (root, path, snapshot)
        }
        (None, None) => return Err(usage("the note has no path").into()),
    };
    let whole = root.join(&path);
    let plain = |path: &Path| {
        let text = path.to_str().map(str::to_owned);
        text.ok_or_else(|| {
            let shown = whole.display();
            usage(format!("the path of '{shown}' is no plain text"))
        })
    };
    let repository = place::repository(&root);
    let note = Note {
        schema: FORMAT,
        id: old.as_ref().map_or(String::new(), |old| old.id.clone()),
        session: session.id.clone(),
        text,
        created: old.as_ref().map_or(now, |old| old.created),
        updated: now,
        expires: now + KEPT,
        root: plain(&root)?,
        path: match cfg!(windows) {
            true => plain(&path)?.replace('\\', "/"),
            false => plain(&path)?,
        },
        repository: repository.as_deref().map(plain).transpose()?,
        snapshot,
    };
    Ok((old.map(|old| old.id), note))
}

/// A note that this session may change.
fn own(store: &Store, id: &str, session: &str) -> Result<Note, Error> {
    let note = existing(store, id)?;
    match note.session == session {
        true => Ok(note),
        false => Err(usage(format!(
            "{id} is a note of session '{0}'; to change it, add --session {0}",
            note.session
        ))),
    }
}

fn existing(store: &Store, id: &str) -> Result<Note, Error> {
    store.find(id)?.ok_or_else(|| {
        let message = format!("there is no note {id}; 'ard note list' shows those of this session");
        Error::new(ErrorCode::NotFound, message)
    })
}

/// Where the text of a note is now, to remember it as it is now.
fn same_place(old: &Note) -> Result<Snapshot, Error> {
    let checked = check(vec![old.clone()], None).remove(0);
    let Some(lines) = checked.found.now else {
        let reason = checked.found.reason.unwrap_or_default();
        return Err(usage(format!(
            "it is not certain what {} is about now: {reason}; say it, as in 'ard note add \
             --replace {0} FILE NAME TEXT'",
            old.id
        )));
    };
    let source = Source::read(&checked.root.join(&old.path))?;
    match (old.snapshot.target, &old.snapshot.symbol) {
        (Target::Symbol, Some(symbol)) => source.snap_symbol(&symbol.kind, &symbol.name, lines),
        _ => Ok(source.snap_lines(lines)),
    }
}

/// The top of the repository, the path from there, and the text.
fn new_place(
    item: &Item,
    path: &str,
    files: &mut HashMap<PathBuf, Source>,
    config: &Config,
) -> Result<(PathBuf, PathBuf, Snapshot), NotFound> {
    let given = names::expand_path(OsStr::new(path))?;
    let Place { path, spans } = Place::parse(&given);
    let span = span_of(item, &path, &spans)?;
    let (root, inner) = locate(&path)?;
    let whole = root.join(&inner);
    let source = match files.entry(whole.clone()) {
        std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
        std::collections::hash_map::Entry::Vacant(entry) => entry.insert(Source::read(&path)?),
    };
    let snapshot = match (&item.symbol, span) {
        (Some(name), None) => {
            let picked = pick(source.outline()?, &path, name, item.line, config);
            let picked = picked.map_err(|error| {
                let command = ["ard", "note", "add"].map(OsString::from);
                let command = [&command[..], &[operand(&path)]].concat();
                let replace = item.replace.iter().flat_map(|id| ["--replace", id]);
                let rest = [item.text.as_str()].into_iter().chain(replace);
                error.of_command(&command).with_rest(rest)
            })?;
            let symbol = picked.symbol;
            let lines = Lines {
                start: symbol.start,
                end: symbol.end,
            };
            source.snap_symbol(symbol.kind.name(), &symbol.name, lines)?
        }
        (None, Some(span)) => {
            let total = source.total();
            if span.start > total {
                let path = path.display();
                let count = plural(total, "line");
                let message = format!("no line {} in '{path}', which has {count}", span.start);
                return Err(Error::new(ErrorCode::NotFound, message).into());
            }
            source.snap_lines(Lines {
                start: span.start,
                end: span.end.unwrap_or(total).min(total),
            })
        }
        _ => unreachable!("span_of() checks it"),
    };
    Ok((root, inner, snapshot))
}

/// The lines that an item is about, if it has no name.
fn span_of(item: &Item, path: &Path, spans: &[Span]) -> Result<Option<Span>, Error> {
    let shown = path.display();
    let named = match (item.start, item.end) {
        (Some(start), end) => Some(Span { start, end }),
        (None, Some(_)) => return Err(usage("'end' needs a 'start'")),
        (None, None) => None,
    };
    let span = match (spans, named) {
        ([], named) => named,
        ([span], None) => Some(*span),
        ([_], Some(_)) => return Err(usage("the lines are given twice")),
        _ => {
            return Err(usage(
                "a note is about one range of lines; make one for each",
            ));
        }
    };
    match (&item.symbol, span) {
        (Some(_), Some(_)) => Err(usage("give either lines or a name, not both")),
        (None, None) => Err(usage(format!(
            "a note is about a part of a file: add the name of a symbol after '{shown}', or lines, \
             as in '{shown}:40-80'"
        ))),
        (None, Some(_)) if item.line.is_some() => Err(usage(
            "--line selects one of several symbols, so give a name",
        )),
        (None, Some(Span { start, end })) if start == 0 || end.is_some_and(|end| end < start) => {
            Err(usage(
                "lines count from 1, and the last one is not before the first",
            ))
        }
        (_, span) => Ok(span),
    }
}

/// The top of the repository that a file is in, and the path from there.
fn locate(path: &Path) -> Result<(PathBuf, PathBuf), Error> {
    let real = path.canonicalize();
    let names = [Some(path), real.as_deref().ok()].into_iter().flatten();
    for name in names.filter_map(Path::file_name) {
        if secret::is_secret(&name.to_string_lossy()) {
            return Err(usage(format!(
                "'{}' is a file for secrets, and a note would keep a copy of its text",
                path.display()
            )));
        }
    }
    real.map_err(|error| cannot_read(path, &error))?;
    // A link is a file of the repository that it is in.
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let dir = place::whole(dir);
    let top = place::top(&dir).to_owned();
    let file = dir.join(path.file_name().unwrap_or_default());
    let inner = file.strip_prefix(&top).unwrap_or(&file).to_owned();
    Ok((top, inner))
}

/// Looks for the texts of notes in their files, or in those of another worktree.
fn check(notes: Vec<Note>, root: Option<&Path>) -> Vec<Checked> {
    let mut files: BTreeMap<(PathBuf, String), Vec<Note>> = BTreeMap::new();
    for note in notes {
        let root = root.map_or_else(|| PathBuf::from(&note.root), Path::to_owned);
        let notes = files.entry((root, note.path.clone())).or_default();
        notes.push(note);
    }
    let files: Vec<_> = files.into_iter().collect();
    let found = in_parallel(&files, |((root, path), notes)| {
        let source = open(root, path);
        let found = notes.iter().map(|note| match &source {
            Ok(source) => note.snapshot.find(source),
            Err(found) => found.clone(),
        });
        found.collect::<Vec<Found>>()
    });
    let files = files.into_iter().zip(found);
    let checked = files.flat_map(|(((root, _), notes), found)| {
        let notes = notes.into_iter().zip(found);
        notes.map(move |(note, found)| Checked {
            root: root.clone(),
            note,
            found,
        })
    });
    checked.collect()
}

/// The file, or what it means for its notes that it cannot be read.
fn open(root: &Path, path: &str) -> Result<Source, Found> {
    let file = root.join(path);
    if !root.is_dir() {
        let reason = "its directory is gone; --root DIR looks in another worktree";
        return Err(Found::missing(reason.to_owned()));
    }
    match fs::metadata(&file) {
        Ok(metadata) if metadata.is_dir() => {
            return Err(Found::missing("it is a directory now".to_owned()));
        }
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Err(Found::missing("no such file".to_owned()));
        }
        _ => {}
    }
    Source::read(&file).map_err(|error| Found {
        state: State::Changed,
        now: None,
        reason: Some(error.message),
    })
}

/// Which notes to list.
#[derive(Debug, Clone, Default)]
pub struct Query {
    /// The one of this call if empty.
    pub sessions: Vec<String>,
    /// Only those about these files, or files in these directories.
    pub paths: Vec<PathBuf>,
    /// Look for the files in this worktree.
    pub root: Option<PathBuf>,
    pub skip: usize,
}

/// The top of the worktree to look in, and its repository.
fn other_root(dir: &Path) -> Result<PathBuf, Error> {
    if !dir.is_dir() {
        let message = format!("'{}' is no directory", dir.display());
        return Err(Error::new(ErrorCode::Io, message));
    }
    Ok(place::top(&place::whole(dir)).to_owned())
}

/// Lists notes with what has become of their texts. Changes nothing.
pub fn list(query: &Query, config: &Config) -> Result<List, Error> {
    let mut sessions: Vec<Session> = Vec::new();
    for id in &query.sessions {
        let session = Session::of_caller(Some(id))?;
        if !sessions.contains(&session) {
            sessions.push(session);
        }
    }
    if sessions.is_empty() {
        sessions.push(Session::of_caller(None)?);
    }
    let store = Store::open()?;
    let mut read = store::Read::default();
    for session in &sessions {
        store.read(&session.id, &mut read)?;
    }
    let root = query.root.as_deref().map(other_root).transpose()?;
    let mut notes = read.notes;
    let mut elsewhere = 0;
    if let Some(root) = &root {
        let repository = place::repository(root);
        let repository = repository.as_deref().and_then(Path::to_str);
        let all = notes.len();
        notes.retain(|note| match &note.repository {
            Some(other) => repository == Some(other),
            None => Path::new(&note.root) == root,
        });
        elsewhere = all - notes.len();
    }
    let mut in_other_worktree = None;
    if !query.paths.is_empty() {
        let paths: Vec<PathBuf> = query.paths.iter().map(|path| place::whole(path)).collect();
        let is_about = |note: &Note, root: &Path| {
            let file = root.join(&note.path);
            paths.iter().any(|path| file.starts_with(path))
        };
        let (about, others): (Vec<Note>, Vec<Note>) = notes
            .into_iter()
            .partition(|note| is_about(note, root.as_deref().unwrap_or(Path::new(&note.root))));
        notes = about;
        if notes.is_empty() && root.is_none() {
            in_other_worktree = paths.iter().find_map(|path| {
                let top = place::top(path);
                let repository = place::repository(top)?;
                let is_same = |note: &&Note| {
                    note.repository.as_deref() == repository.to_str() && is_about(note, top)
                };
                let count = others.iter().filter(is_same).count();
                (count > 0).then(|| (count, top.to_owned()))
            });
        }
    }
    let mut checked = check(notes, root.as_deref());
    checked.sort_by_cached_key(|one| {
        let start = one
            .found
            .now
            .map_or(one.note.snapshot.start, |now| now.start);
        let number: u64 = one.note.id[1..].parse().unwrap_or_default();
        let place = (one.root.clone(), one.note.path.clone(), start);
        (one.found.state.is_outdated(), place, number)
    });
    let mut errors = read.errors;
    errors.sort();
    Ok(List::new(
        output::Listed {
            notes: checked,
            elsewhere,
            in_other_worktree,
            errors,
            sessions,
        },
        query,
        config,
    ))
}

/// A note with what has changed in its text since it was made.
pub fn show(
    id: &str,
    root: Option<&Path>,
    skip: usize,
    col: Option<usize>,
    config: &Config,
) -> Result<Comparison, Error> {
    let session = Session::of_caller(None)?;
    let store = Store::open()?;
    let note = existing(&store, &id_of(id)?)?;
    let other = root.map(other_root).transpose()?;
    let mut checked = check(vec![note], other.as_deref());
    let checked = checked.remove(0);
    let source = open(&checked.root, &checked.note.path).ok();
    Comparison::new(checked, source.as_ref(), session, root, (skip, col), config)
}

/// Deletes notes of the session, or none if there is something wrong with one of the
/// numbers.
pub fn remove(ids: &[String], session: Option<&str>) -> Result<Removed, Error> {
    let session = Session::of_caller(session)?;
    let store = Store::open()?;
    let mut numbers: Vec<String> = Vec::new();
    for id in ids {
        let id = id_of(id)?;
        if !numbers.contains(&id) {
            numbers.push(id);
        }
    }
    for id in &numbers {
        own(&store, id, &session.id)?;
    }
    let locked = store.lock()?;
    let notes = numbers.iter().map(|id| own(&store, id, &session.id));
    let notes: Vec<Note> = notes.collect::<Result<_, _>>()?;
    for note in &notes {
        locked.remove(note)?;
    }
    Ok(Removed {
        session,
        removed: numbers,
    })
}
