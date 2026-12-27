//! Result envelope, error codes and exit codes shared by every command.

use std::fmt;

use serde::Serialize;

/// Version of the JSON envelope. Within 1.x, fields are only ever added.
pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitCode {
    Success = 0,
    NotFound = 1,
    Error = 2,
    Ambiguous = 3,
}

impl From<ExitCode> for std::process::ExitCode {
    fn from(code: ExitCode) -> Self {
        Self::from(code as u8)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Usage,
    /// The file was read, but it holds no such symbol or match.
    NotFound,
    /// Includes a missing file: the lookup never took place.
    Io,
    Binary,
    UnsupportedLanguage,
    Ambiguous,
}

impl ErrorCode {
    pub fn exit_code(self) -> ExitCode {
        match self {
            Self::NotFound => ExitCode::NotFound,
            Self::Ambiguous => ExitCode::Ambiguous,
            Self::Usage | Self::Io | Self::Binary | Self::UnsupportedLanguage => ExitCode::Error,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Error {
    pub code: ErrorCode,
    pub message: String,
}

impl Error {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

/// The JSON object every command prints under `--json`. All keys are always
/// present; those that do not apply are `null`.
#[derive(Debug, Serialize)]
pub struct Envelope<T> {
    schema: u32,
    ok: bool,
    /// `None` when the arguments did not name a known command.
    command: Option<&'static str>,
    data: Option<T>,
    truncated: bool,
    next: Option<Vec<String>>,
    error: Option<Error>,
}

impl<T: Serialize> Envelope<T> {
    pub fn success(command: &'static str, data: T) -> Self {
        Self {
            schema: SCHEMA_VERSION,
            ok: true,
            command: Some(command),
            data: Some(data),
            truncated: false,
            next: None,
            error: None,
        }
    }

    /// Marks the result as cut short. `next` is the argument vector that
    /// continues it, starting with `ard`.
    pub fn truncated(mut self, next: Option<Vec<String>>) -> Self {
        self.truncated = true;
        self.next = next;
        self
    }

    /// A failure that leaves something to choose from.
    pub fn failure_with(command: &'static str, error: Error, data: T) -> Self {
        Self {
            ok: false,
            error: Some(error),
            ..Self::success(command, data)
        }
    }

    /// The result is good as far as it goes, but `error` kept it from being whole.
    pub fn incomplete(self, error: Option<Error>) -> Self {
        Self {
            ok: self.ok && error.is_none(),
            error: error.or(self.error),
            ..self
        }
    }

    /// Some parts of the result failed, and say so themselves.
    pub fn partly_failed(command: &'static str, data: T) -> Self {
        Self {
            ok: false,
            ..Self::success(command, data)
        }
    }

    /// `T` must hold strings, not `Path`s: a non-UTF-8 path cannot be
    /// serialized, so commands convert paths before they get here.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("result data serializes to JSON")
    }
}

impl Envelope<()> {
    pub fn failure(command: Option<&'static str>, error: Error) -> Self {
        Self {
            schema: SCHEMA_VERSION,
            ok: false,
            command,
            data: None,
            truncated: false,
            next: None,
            error: Some(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_error_code_has_its_documented_name_and_exit_code() {
        let table = [
            (ErrorCode::Usage, "usage", 2),
            (ErrorCode::NotFound, "not_found", 1),
            (ErrorCode::Io, "io", 2),
            (ErrorCode::Binary, "binary", 2),
            (ErrorCode::UnsupportedLanguage, "unsupported_language", 2),
            (ErrorCode::Ambiguous, "ambiguous", 3),
        ];
        for (code, name, exit) in table {
            assert_eq!(serde_json::to_value(code).unwrap(), name);
            assert_eq!(code.exit_code() as u8, exit, "{name}");
        }
        assert_eq!(ExitCode::Success as u8, 0);
    }
}
