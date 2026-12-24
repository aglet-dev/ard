//! Limits and switches, resolved from options, environment and defaults.

use std::ffi::OsString;
use std::num::NonZeroUsize;

use crate::model::{Error, ErrorCode};

pub const DEFAULT_MAX_CHARS: NonZeroUsize = NonZeroUsize::new(12_000).unwrap();
pub const DEFAULT_MAX_LINE_LEN: NonZeroUsize = NonZeroUsize::new(300).unwrap();
pub const DEFAULT_MAX_MATCHES: NonZeroUsize = NonZeroUsize::new(20).unwrap();

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Character budget for the body of one output.
    pub max_chars: NonZeroUsize,
    /// Characters shown of a single line.
    pub max_line_len: NonZeroUsize,
    /// Matches returned by one search.
    pub max_matches: NonZeroUsize,
    /// Shims hand every call to the system command. Any value but `0` turns
    /// this on, so a value like `true` never leaves a shim active by surprise.
    pub passthrough: bool,
    /// Text output shows code as it is in the file.
    pub no_line_numbers: bool,
    /// Notebooks and PDF files are read as what they are, not as a document.
    pub raw: bool,
}

/// Values given on the command line, which win over the environment.
#[derive(Debug, Clone, Default)]
pub struct Overrides {
    pub max_chars: Option<NonZeroUsize>,
    pub max_line_len: Option<NonZeroUsize>,
    pub max_matches: Option<NonZeroUsize>,
    /// Has no variable: a plain `ard read` always has line numbers.
    pub no_line_numbers: bool,
    /// Has no variable either.
    pub raw: bool,
}

/// What to do with a variable that holds an invalid limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnInvalid {
    /// Native commands: report it as a usage error.
    Reject,
    /// Shims: a drop-in for `cat` must not fail over an `ard` setting.
    UseDefault,
}

impl Config {
    /// `env` looks up a variable; pass `|name| std::env::var_os(name)`.
    ///
    /// A variable that an override replaces is not read, so an option also
    /// works around an invalid variable.
    pub fn resolve(
        overrides: &Overrides,
        on_invalid: OnInvalid,
        env: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Self, Error> {
        let limit = |given: Option<NonZeroUsize>, name: &str, default: NonZeroUsize| match given {
            Some(value) => Ok(value),
            None => limit_from_env(&env, name, default, on_invalid),
        };
        Ok(Self {
            max_chars: limit(overrides.max_chars, "ARD_MAX_CHARS", DEFAULT_MAX_CHARS)?,
            max_line_len: limit(
                overrides.max_line_len,
                "ARD_MAX_LINE_LEN",
                DEFAULT_MAX_LINE_LEN,
            )?,
            max_matches: limit(
                overrides.max_matches,
                "ARD_MAX_MATCHES",
                DEFAULT_MAX_MATCHES,
            )?,
            passthrough: env("ARD_PASSTHROUGH").is_some_and(|value| value != "0"),
            no_line_numbers: overrides.no_line_numbers,
            raw: overrides.raw,
        })
    }
}

/// Parses a limit from an option or a variable.
pub fn parse_limit(text: &str) -> Result<NonZeroUsize, String> {
    text.parse()
        .map_err(|_| "expected a whole number of at least 1".to_owned())
}

fn limit_from_env(
    env: impl Fn(&str) -> Option<OsString>,
    name: &str,
    default: NonZeroUsize,
    on_invalid: OnInvalid,
) -> Result<NonZeroUsize, Error> {
    let Some(raw) = env(name) else {
        return Ok(default);
    };
    let text = raw.to_string_lossy();
    match (parse_limit(&text), on_invalid) {
        (Ok(value), _) => Ok(value),
        (Err(_), OnInvalid::UseDefault) => Ok(default),
        (Err(reason), OnInvalid::Reject) => Err(Error::new(
            ErrorCode::Usage,
            format!("invalid value '{text}' for {name}: {reason}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(value: usize) -> NonZeroUsize {
        NonZeroUsize::new(value).unwrap()
    }

    fn env_of(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        move |name| {
            let found = vars.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| value.into())
        }
    }

    #[test]
    fn defaults_apply_when_nothing_is_set() {
        let config = Config::resolve(&Overrides::default(), OnInvalid::Reject, |_| None).unwrap();
        assert_eq!(
            config,
            Config {
                max_chars: n(12_000),
                max_line_len: n(300),
                max_matches: n(20),
                passthrough: false,
                no_line_numbers: false,
                raw: false,
            }
        );
    }

    #[test]
    fn option_beats_environment_beats_default_for_each_limit() {
        let vars = [("ARD_MAX_CHARS", "500"), ("ARD_MAX_MATCHES", "7")];
        let overrides = Overrides {
            max_chars: Some(n(100)),
            ..Overrides::default()
        };
        let config = Config::resolve(&overrides, OnInvalid::Reject, env_of(&vars)).unwrap();
        assert_eq!(config.max_chars, n(100));
        assert_eq!(config.max_matches, n(7));
        assert_eq!(config.max_line_len, DEFAULT_MAX_LINE_LEN);
    }

    #[test]
    fn native_mode_rejects_each_invalid_value_and_names_the_variable() {
        let too_large = format!("{}0", usize::MAX);
        for name in ["ARD_MAX_CHARS", "ARD_MAX_LINE_LEN", "ARD_MAX_MATCHES"] {
            for value in ["0", "-1", "abc", "1.5", "", " 5", &too_large] {
                let vars = [(name, value)];
                let error =
                    Config::resolve(&Overrides::default(), OnInvalid::Reject, env_of(&vars))
                        .unwrap_err();
                assert_eq!(error.code, ErrorCode::Usage, "{name}={value}");
                assert!(error.message.contains(name), "{}", error.message);
            }
        }
    }

    #[test]
    fn any_passthrough_value_but_zero_turns_it_on_in_both_modes() {
        for on_invalid in [OnInvalid::Reject, OnInvalid::UseDefault] {
            for (value, expected) in [("0", false), ("1", true), ("true", true), ("", true)] {
                let vars = [("ARD_PASSTHROUGH", value)];
                let config =
                    Config::resolve(&Overrides::default(), on_invalid, env_of(&vars)).unwrap();
                assert_eq!(config.passthrough, expected, "{value:?}");
            }
        }
    }

    #[test]
    fn shim_mode_replaces_only_the_invalid_value() {
        let vars = [
            ("ARD_MAX_CHARS", "abc"),
            ("ARD_MAX_LINE_LEN", "80"),
            ("ARD_PASSTHROUGH", "1"),
        ];
        let config =
            Config::resolve(&Overrides::default(), OnInvalid::UseDefault, env_of(&vars)).unwrap();
        assert_eq!(config.max_chars, DEFAULT_MAX_CHARS);
        assert_eq!(config.max_line_len, n(80));
        assert!(config.passthrough);
    }

    #[test]
    fn an_option_works_around_an_invalid_variable() {
        let vars = [("ARD_MAX_CHARS", "abc")];
        let overrides = Overrides {
            max_chars: Some(n(100)),
            ..Overrides::default()
        };
        let config = Config::resolve(&overrides, OnInvalid::Reject, env_of(&vars)).unwrap();
        assert_eq!(config.max_chars, n(100));
    }
}
