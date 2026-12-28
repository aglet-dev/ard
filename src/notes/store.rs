//! Where notes are kept: a file for each, in a folder for each session. So a note
//! that cannot be read takes no other one with it.
//!
//! Whoever changes something holds the lock. Whoever reads does not have to, as a
//! file is only ever replaced as a whole.

use std::env;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::Note;
use crate::model::{Error, ErrorCode};
use crate::private::{check_owner, create_folder, hide_folder, open, replace};

/// How often notes that have expired are looked for.
const SWEEP_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const NEXT: &str = "next";
const SWEPT: &str = "swept";

/// Seconds since 1970.
pub fn now() -> u64 {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs())
}

/// Notes of one or more sessions.
#[derive(Debug, Default)]
pub struct Read {
    pub notes: Vec<Note>,
    /// Why others could not be read.
    pub errors: Vec<String>,
}

pub struct Store {
    /// The folder of `ard` for what lasts, and the one for notes in it.
    state: PathBuf,
    folder: PathBuf,
}

/// Everything else waits until this is dropped.
pub struct Locked<'a> {
    store: &'a Store,
    _lock: File,
}

impl Store {
    pub fn open() -> Result<Self, Error> {
        let state = state_folder(|name| env::var_os(name).map(PathBuf::from))?;
        Ok(Self {
            folder: state.join("notes"),
            state,
        })
    }

    fn failed(&self, error: &io::Error) -> Error {
        let folder = self.folder.display();
        let message = format!(
            "cannot use '{folder}', where notes are: {error}; ARD_STATE_DIR can name another \
             folder for them"
        );
        Error::new(ErrorCode::Io, message)
    }

    /// Whether there are any notes, which nobody else could have put there.
    fn exists(&self) -> Result<bool, Error> {
        match check_owner(&self.folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            result => result.map(|()| true).map_err(|error| self.failed(&error)),
        }
    }

    /// All notes of a session that have not expired. Changes nothing.
    pub fn read(&self, session: &str, read: &mut Read) -> Result<(), Error> {
        if !self.exists()? {
            return Ok(());
        }
        let entries = match fs::read_dir(self.folder.join(session)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            entries => entries.map_err(|error| self.failed(&error))?,
        };
        let now = now();
        for entry in entries {
            let path = entry.map_err(|error| self.failed(&error))?.path();
            if path.extension() != Some(OsStr::new("json")) {
                continue;
            }
            match read_note(&path) {
                // Some file systems take `A` and `a` for the same folder.
                Ok(Some(note)) if note.session == session && note.expires > now => {
                    read.notes.push(note);
                }
                Ok(_) => {}
                Err(error) => read.errors.push(error),
            }
        }
        Ok(())
    }

    /// The note with this number, of whatever session.
    pub fn find(&self, id: &str) -> Result<Option<Note>, Error> {
        if !self.exists()? {
            return Ok(None);
        }
        for folder in self.sessions().map_err(|error| self.failed(&error))? {
            let note = read_note(&folder.join(format!("{id}.json")));
            let note = note.map_err(|error| Error::new(ErrorCode::Io, error))?;
            if let Some(note) = note.filter(|note| note.expires > now()) {
                return Ok(Some(note));
            }
        }
        Ok(None)
    }

    fn sessions(&self) -> io::Result<Vec<PathBuf>> {
        let mut folders = Vec::new();
        for entry in fs::read_dir(&self.folder)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                folders.push(entry.path());
            }
        }
        Ok(folders)
    }

    pub fn lock(&self) -> Result<Locked<'_>, Error> {
        let lock = || {
            if let Some(above) = self.state.parent() {
                fs::create_dir_all(above)?;
            }
            for folder in [&self.state, &self.folder] {
                create_folder(folder)?;
                hide_folder(folder)?;
            }
            let lock = open(&self.folder.join("lock"), File::options().append(true))?;
            lock.lock()?;
            Ok(lock)
        };
        let lock = lock().map_err(|error: io::Error| self.failed(&error))?;
        let locked = Locked {
            store: self,
            _lock: lock,
        };
        locked.sweep();
        Ok(locked)
    }
}

impl Locked<'_> {
    /// Takes the next `count` numbers and returns the first of them. A number is
    /// never given again, or one could stand for a note that somebody else means.
    pub fn take_numbers(&self, count: u64) -> Result<u64, Error> {
        let store = self.store;
        let path = store.folder.join(NEXT);
        let take = || {
            let next = match fs::read_to_string(&path) {
                Ok(text) => text.trim().parse().ok(),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            };
            let next = match next {
                Some(next) => next,
                None => self.highest()? + 1,
            };
            let text = (next + count).to_string();
            replace(&path, &store.folder.join("next.new"), text.as_bytes())?;
            Ok(next)
        };
        take().map_err(|error| store.failed(&error))
    }

    fn highest(&self) -> io::Result<u64> {
        let mut highest = 0;
        for folder in self.store.sessions()? {
            for entry in fs::read_dir(folder)? {
                let path = entry?.path();
                let name = path.file_stem().and_then(OsStr::to_str);
                let number = name.and_then(|name| name.strip_prefix('n')?.parse().ok());
                highest = highest.max(number.unwrap_or(0));
            }
        }
        Ok(highest)
    }

    pub fn write(&self, note: &Note) -> Result<(), Error> {
        let folder = self.store.folder.join(&note.session);
        let write = || {
            create_folder(&folder)?;
            let bytes = serde_json::to_vec(note)?;
            let path = folder.join(format!("{}.json", note.id));
            replace(&path, &folder.join("new"), &bytes)
        };
        write().map_err(|error: io::Error| self.store.failed(&error))
    }

    pub fn remove(&self, note: &Note) -> Result<(), Error> {
        let folder = self.store.folder.join(&note.session);
        let removed = fs::remove_file(folder.join(format!("{}.json", note.id)));
        // Fails if there are others.
        let _ = fs::remove_dir(&folder);
        removed.map_err(|error| self.store.failed(&error))
    }

    /// Deletes notes that have expired. The next time will do, if that fails.
    fn sweep(&self) {
        let mark = self.store.folder.join(SWEPT);
        let last = fs::metadata(&mark).and_then(|metadata| metadata.modified());
        let age = last.ok().and_then(|last| last.elapsed().ok());
        if age.is_some_and(|age| age < SWEEP_EVERY) {
            return;
        }
        let now = now();
        for folder in self.store.sessions().unwrap_or_default() {
            for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
                let note = read_note(&entry.path());
                if let Ok(Some(note)) = note
                    && note.expires <= now
                {
                    let _ = fs::remove_file(entry.path());
                }
            }
            let _ = fs::remove_dir(&folder);
        }
        let _ = replace(&mark, &mark.with_extension("new"), b"");
    }
}

/// `None` if there is no such file.
fn read_note(path: &Path) -> Result<Option<Note>, String> {
    let failed = |error: &dyn std::fmt::Display| {
        let path = path.display();
        format!("the note in '{path}' cannot be read: {error}")
    };
    let bytes = match fs::read(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        bytes => bytes.map_err(|error| failed(&error))?,
    };
    let note = serde_json::from_slice(&bytes);
    note.map(Some).map_err(|error| failed(&error))
}

/// It has to last longer than what is in the folder for temporary files.
fn state_folder(variable: impl Fn(&str) -> Option<PathBuf>) -> Result<PathBuf, Error> {
    let variable = |name| variable(name).filter(|path: &PathBuf| !path.as_os_str().is_empty());
    if let Some(folder) = variable("ARD_STATE_DIR") {
        return match folder.is_absolute() {
            true => Ok(folder),
            false => Err(Error::new(
                ErrorCode::Usage,
                "ARD_STATE_DIR has to be a whole path",
            )),
        };
    }
    let given = |name| variable(name).filter(|path| path.is_absolute());
    let folder = match cfg!(windows) {
        true => given("LOCALAPPDATA"),
        false => given("XDG_STATE_HOME").or_else(|| Some(given("HOME")?.join(".local/state"))),
    };
    folder.map(|folder| folder.join("ard")).ok_or_else(|| {
        let message = "there is no HOME, where notes are kept; set ARD_STATE_DIR to a folder";
        Error::new(ErrorCode::Io, message)
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn notes_are_in_the_folder_for_state() {
        let of = |vars: &[(&str, &str)]| {
            let found = state_folder(|name| {
                let found = vars.iter().find(|(key, _)| *key == name);
                found.map(|(_, value)| value.into())
            });
            found.map(|path| path.to_str().unwrap().to_owned())
        };
        let home = ("HOME", "/h");
        let xdg = ("XDG_STATE_HOME", "/x");
        assert_eq!(of(&[home]).unwrap(), "/h/.local/state/ard");
        assert_eq!(of(&[home, xdg]).unwrap(), "/x/ard");
        assert_eq!(
            of(&[home, ("XDG_STATE_HOME", "x")]).unwrap(),
            "/h/.local/state/ard"
        );
        assert_eq!(of(&[home, xdg, ("ARD_STATE_DIR", "/own")]).unwrap(), "/own");
        assert!(of(&[home, ("ARD_STATE_DIR", "own")]).is_err());
        assert!(of(&[]).is_err());
    }
}
