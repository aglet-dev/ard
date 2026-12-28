//! Which session a call belongs to. The rules are those of `ash`, so that the
//! two speak of the same one.

use std::env;
use std::ffi::OsString;
use std::path::Path;

use serde::Serialize;

use crate::elsewhere::called_in;
use crate::model::{Error, ErrorCode};
use crate::reader::on_one_line;

const MAX_ID: usize = 100;

/// Where the ID of a session is from. This tells whether the program that started
/// an agent has passed one on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// `--session`
    Option,
    /// `ASH_SESSION`
    Env,
    /// Claude Code
    Claude,
    /// The top directory of the repository.
    Repo,
    /// The current directory, which is in no repository.
    Cwd,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Self::Option => "option",
            Self::Env => "env",
            Self::Claude => "claude",
            Self::Repo => "repo",
            Self::Cwd => "cwd",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    pub source: Source,
}

impl Session {
    /// The one of this call. `given` is the ID from the command line.
    pub fn of_caller(given: Option<&str>) -> Result<Self, Error> {
        Self::find(given, |name| env::var_os(name), &called_in())
    }

    fn find(
        given: Option<&str>,
        env: impl Fn(&str) -> Option<OsString>,
        dir: &Path,
    ) -> Result<Self, Error> {
        let variable = |name| env(name).filter(|id: &OsString| !id.is_empty());
        let given = given.map(|id| (id.to_owned(), "--session", Source::Option));
        let given = given.or_else(|| {
            let id = variable("ASH_SESSION")?.to_string_lossy().into_owned();
            Some((id, "ASH_SESSION", Source::Env))
        });
        if let Some((id, name, source)) = given {
            if is_id(&id) {
                return Ok(Self { id, source });
            }
            return Err(Error::new(
                ErrorCode::Usage,
                format!(
                    "invalid value '{}' for {name}: only letters, digits, '.', '_' and '-' can be \
                     used, and at most {MAX_ID} of them",
                    on_one_line(&id)
                ),
            ));
        }
        if let Some(host) = variable("CLAUDE_CODE_SESSION_ID") {
            let host = host.to_string_lossy();
            let id = format!("claude-{host}");
            return Ok(Self {
                id: match is_id(&id) {
                    true => id,
                    false => format!("claude-{:016x}", hash(host.as_bytes())),
                },
                source: Source::Claude,
            });
        }
        if dir.as_os_str().is_empty() {
            let message = "the current directory is gone";
            return Err(Error::new(ErrorCode::Io, message));
        }
        let (top, source) = match workspace(dir) {
            Some(top) => (top, Source::Repo),
            None => (dir, Source::Cwd),
        };
        let name = top.file_name().unwrap_or_default().to_string_lossy();
        let name = name.chars().take(40);
        let name: String = name.map(|c| if is_allowed(c) { c } else { '_' }).collect();
        let hash = hash(top.as_os_str().as_encoded_bytes()) as u32;
        let id = format!("{name}-{hash:08x}");
        Ok(Self { id, source })
    }
}

/// The top directory of the repository, of the worktree of git or of the workspace
/// of jj that this directory is in.
pub fn workspace(dir: &Path) -> Option<&Path> {
    let is_top = |dir: &&Path| [".git", ".jj"].iter().any(|name| dir.join(name).exists());
    dir.ancestors().find(is_top)
}

fn is_allowed(c: char) -> bool {
    c.is_ascii_alphanumeric() || "._-".contains(c)
}

/// It is the name of a file or folder and must not lead to another one.
fn is_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(is_allowed) && id.len() <= MAX_ID && id != "." && id != ".."
}

/// FNV-1a.
fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn of(given: Option<&str>, vars: &[(&str, &str)], dir: &Path) -> Result<Session, Error> {
        let env = |name: &str| {
            let found = vars.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| value.into())
        };
        Session::find(given, env, dir)
    }

    /// The expected values are from the tests and the source of `ash`.
    #[test]
    fn sessions_are_those_of_ash() {
        let of = |given, vars: &[(&str, &str)], dir: &str| {
            let session = of(given, vars, Path::new(dir))?;
            Ok::<_, Error>((session.id, session.source))
        };
        let host = ("CLAUDE_CODE_SESSION_ID", "0b1c-22");
        let own = ("ASH_SESSION", "task-42");
        let expected = |id: &str, source| (id.to_owned(), source);
        assert_eq!(
            of(Some("mine"), &[host, own], "/x").unwrap(),
            expected("mine", Source::Option)
        );
        assert_eq!(
            of(None, &[host, own], "/x").unwrap(),
            expected("task-42", Source::Env)
        );
        for vars in [&[host][..], &[host, ("ASH_SESSION", "")]] {
            assert_eq!(
                of(None, vars, "/x").unwrap(),
                expected("claude-0b1c-22", Source::Claude)
            );
        }
        let long = "x".repeat(101);
        for id in ["", ".", "..", "../x", "a b", "漢", &long] {
            assert!(of(Some(id), &[], "/x").is_err(), "{id}");
        }
        assert!(of(None, &[("ASH_SESSION", "../x")], "/x").is_err());
        let (odd, _) = of(None, &[("CLAUDE_CODE_SESSION_ID", "../a b")], "/x").unwrap();
        assert!(is_id(&odd), "{odd}");
        assert_eq!(hash(b"foobar"), 0x8594_4171_f739_67e8);
        let (plain, source) = of(None, &[], "/no/such/dir x").unwrap();
        assert!(plain.starts_with("dir_x-"), "{plain}");
        assert_eq!(source, Source::Cwd);
        assert!(of(None, &[], "").is_err());
    }

    #[test]
    fn all_directories_of_a_workspace_have_one_session() {
        let top = env::temp_dir().join(format!("ard-session-{}", std::process::id()));
        fs::create_dir_all(top.join("a/b")).unwrap();
        for name in [".git", ".jj"] {
            fs::create_dir(top.join(name)).unwrap();
            let one = of(None, &[], &top).unwrap();
            assert_eq!(one.source, Source::Repo);
            assert_eq!(one, of(None, &[], &top.join("a/b")).unwrap(), "{name}");
            fs::remove_dir(top.join(name)).unwrap();
        }
        fs::remove_dir_all(top).unwrap();
    }
}
