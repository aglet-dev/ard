//! Tells whether standard output is still the one the agent collects.
//!
//! The entry point, `ard exec` or the file that bash reads, records which open
//! pipe or file its standard output is. Inside a pipeline, a redirection or a
//! command substitution, standard output is another one.

use std::fmt;

use super::sys;

pub const VARIABLE: &str = "ARD_STDOUT_ID";

/// Identifies an open file, pipe, socket or terminal while it is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub volume: u64,
    pub file: u128,
}

impl fmt::Display for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.volume, self.file)
    }
}

pub fn of_stdout() -> Option<Identity> {
    sys::stream_identity(1)
}

/// The value to record for an entry point with this output.
///
/// Unix reuses the numbers of closed pipes and deleted files, so a server that
/// an earlier command left running could meet its old number again. The process
/// that is the entry point holds its output open, which rules that out while
/// it runs. Windows does not reuse the numbers.
pub fn record(stdout: Identity, entry_process: u32) -> String {
    if cfg!(unix) {
        format!("{stdout}:{entry_process}")
    } else {
        stdout.to_string()
    }
}

/// Whether standard output is the recorded one. Without a valid record, it
/// counts as another one.
pub fn is_entry_stdout() -> bool {
    let Some(recorded) = std::env::var(VARIABLE).ok() else {
        return false;
    };
    matches(&recorded, of_stdout(), sys::is_running)
}

fn matches(recorded: &str, stdout: Option<Identity>, is_running: impl Fn(u32) -> bool) -> bool {
    let Some(stdout) = stdout else {
        return false;
    };
    let entry = if cfg!(unix) {
        let process = recorded.rsplit(':').next().and_then(|id| id.parse().ok());
        process.filter(|process| *process > 0 && is_running(*process))
    } else {
        Some(0)
    };
    entry.is_some_and(|process| record(stdout, process) == recorded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_matches_only_the_same_output() {
        let stdout = Identity {
            volume: 7,
            file: 1 << 70,
        };
        let other = Identity {
            volume: 8,
            ..stdout
        };
        let recorded = record(stdout, 42);
        assert!(matches(&recorded, Some(stdout), |process| process == 42));
        assert!(!matches(&recorded, Some(other), |_| true));
        assert!(!matches(&recorded, None, |_| true));
        for damaged in ["", ":", "::", "7", "7:", "x:y:42", "7:1:0", "7:1:-1"] {
            assert!(!matches(damaged, Some(stdout), |_| true), "{damaged:?}");
        }
        assert!(!matches(&format!("{recorded} "), Some(stdout), |_| true));
    }

    #[cfg(unix)]
    #[test]
    fn a_record_of_a_finished_process_does_not_count() {
        let stdout = Identity { volume: 7, file: 9 };
        assert_eq!(record(stdout, 42), "7:9:42");
        assert!(!matches("7:9:42", Some(stdout), |_| false));
        assert!(!matches("7:9", Some(stdout), |_| true));
    }
}
