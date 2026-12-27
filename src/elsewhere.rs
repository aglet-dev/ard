//! Commands that work in another directory than the one they are called in.
//!
//! `ard -C DIR` goes there before anything else, as git does, so that no other
//! part of the program has to know. The commands that it prints go there, too.

use std::env;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

use crate::diff::vcs::{Found, GIT_VARIABLES};
use crate::model::{Error, ErrorCode};

/// What follows `ard` in every command that is printed.
static OPTIONS: Mutex<Vec<OsString>> = Mutex::new(Vec::new());
static CALLED_IN: OnceLock<PathBuf> = OnceLock::new();

/// Makes `dir` the current directory. `given` are the arguments that said so.
///
/// Has to be called before there are other threads.
pub fn enter(dir: &Path, given: &[OsString]) -> Result<(), Error> {
    let before = called_in();
    env::set_current_dir(dir).map_err(|error| {
        let dir = dir.display();
        Error::new(ErrorCode::Io, format!("cannot go to '{dir}': {error}"))
    })?;
    let _ = CALLED_IN.set(before);
    let here = env::current_dir().unwrap_or_default();
    if Found::on_disk(&here).is_some() {
        // In a hook, they would lead back to the repository that it is for.
        for name in GIT_VARIABLES {
            // SAFETY: there are no other threads.
            unsafe { env::remove_var(name) };
        }
    }
    let mut options = OPTIONS.lock().unwrap_or_else(PoisonError::into_inner);
    options.extend_from_slice(given);
    Ok(())
}

/// Where the caller stands.
pub(crate) fn called_in() -> PathBuf {
    let dir = CALLED_IN.get().cloned();
    dir.unwrap_or_else(|| env::current_dir().unwrap_or_default())
}

/// The command as the caller has to give it.
pub(crate) fn command(args: &[OsString]) -> Vec<OsString> {
    let options = OPTIONS.lock().unwrap_or_else(PoisonError::into_inner);
    match args {
        [program, rest @ ..] if program == OsStr::new("ard") => {
            [std::slice::from_ref(program), &options[..], rest].concat()
        }
        _ => args.to_vec(),
    }
}
