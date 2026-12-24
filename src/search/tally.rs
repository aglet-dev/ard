//! What a search found in all, whatever is shown of it.

use std::path::Path;

use super::scan;
use crate::budget::elide_middle;
use crate::encoding::TextEncoding;
use crate::reader::on_one_line;

/// Header and hints share 500 characters, not counting commands.
const MAX_NOTE_PATH: usize = 100;

/// Takes in the files with a match, in path order.
pub(super) trait Found {
    fn tally(&mut self) -> &mut Tally;

    /// Matching lines that are needed at most. Others are only counted.
    fn wanted(&self) -> usize;

    /// Nothing more is shown.
    fn is_full(&self) -> bool;

    /// Takes in the next file with its number of matches. `lines` may end after
    /// the first match that is not shown any more.
    fn take(
        &mut self,
        path: &Path,
        encoding: &TextEncoding,
        lines: Vec<scan::Line>,
        matches: usize,
    );
}

#[derive(Debug, Default)]
pub(super) struct Tally {
    /// Matching lines.
    pub matches: usize,
    /// Files with a match.
    pub files: usize,
    /// Files found in directories, with a match or without.
    pub listed: usize,
    /// Files and directories that could not be read.
    pub unreadable: usize,
    first_unreadable: Option<String>,
}

impl Tally {
    pub fn add(&mut self, matches: usize) {
        self.matches += matches;
        self.files += usize::from(matches > 0);
    }

    /// `message` starts with the path.
    pub fn note_unreadable(&mut self, message: String) {
        self.unreadable += 1;
        let short = message.strip_prefix("./").map(str::to_owned);
        let message = short.unwrap_or(message);
        self.first_unreadable.get_or_insert(message);
    }

    pub fn unreadable_note(&self) -> Option<String> {
        let first = on_one_line(self.first_unreadable.as_ref()?);
        let first = elide_middle(&first, MAX_NOTE_PATH);
        Some(match self.unreadable {
            1 => format!("this could not be read: {first}"),
            count => format!("{count} files or directories could not be read, first: {first}"),
        })
    }
}

/// A search of which only the total matters.
impl Found for Tally {
    fn tally(&mut self) -> &mut Tally {
        self
    }

    fn wanted(&self) -> usize {
        0
    }

    fn is_full(&self) -> bool {
        true
    }

    fn take(&mut self, _: &Path, _: &TextEncoding, _: Vec<scan::Line>, matches: usize) {
        self.add(matches);
    }
}
