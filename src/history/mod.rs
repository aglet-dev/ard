//! What git and jj know about the past: files as they were, the commits that
//! changed something, and the commit that each line is from.

pub mod blame;
pub mod log;
mod repository;
pub mod version;

pub(crate) const OLDER: &str = "or an older one, which this shallow clone does not have";

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use serde::Serialize;

use self::repository::{Repository, SHORT_COMMIT};
use crate::diff::patch;
use crate::diff::vcs::{failure, path_from_bytes};
use crate::model::Error;
use crate::reader::on_one_line;

/// Commit, name, date, author, parents and message, each ended by a NUL.
/// Before them is a field that no path and no status can be.
const FORMAT: &str = "--format=%x00//%x00%H%x00%h%x00%as%x00%an%x00%P%x00%B%x00";
const FIELDS: usize = 6;

/// How a commit is told. The address of its author is left out: it is long,
/// and private.
#[derive(Debug, Clone, Serialize)]
pub struct Commit {
    /// Short, and taken by every command. In jj, the change.
    pub name: String,
    pub commit: String,
    /// The change of jj, in a repository of both where `name` is that of git.
    /// `None` if jj does not have the commit, or if it is one of several.
    pub change: Option<String>,
    /// When it was written, as `2024-01-31`.
    pub date: String,
    pub author: String,
    pub subject: String,
    /// More than one for a merge.
    pub parents: usize,
    /// Older commits exist, but this clone does not have them, so this one
    /// seems to have added everything.
    pub shallow: bool,
    /// `false` for a working copy of jj with changes that jj has not recorded
    /// yet: `commit` was made for this answer, and jj will name it differently.
    pub recorded: bool,
    #[serde(skip)]
    message: String,
    /// What follows the fields: the file, or a patch.
    #[serde(skip)]
    rest: Vec<u8>,
}

impl Commit {
    /// Takes the output of `git log` with `FORMAT` apart.
    fn parse_all(output: &[u8], shallow: &[String]) -> Result<Vec<Self>, Error> {
        let mut fields = output.split(|byte| *byte == 0).peekable();
        let mut commits = Vec::new();
        while let Some(field) = fields.next() {
            if field != b"//" {
                continue;
            }
            let texts: Vec<String> = fields
                .by_ref()
                .take(FIELDS)
                .map(|field| String::from_utf8_lossy(field).into_owned())
                .collect();
            let Ok([commit, name, date, author, parents, message]) =
                <[String; FIELDS]>::try_from(texts)
            else {
                return Err(failure("git log printed something unexpected"));
            };
            let mut rest: Vec<u8> = Vec::new();
            while let Some(field) = fields.next_if(|field| *field != b"//") {
                rest.extend(field);
                rest.push(0);
            }
            commits.push(Self {
                shallow: shallow.contains(&commit),
                recorded: true,
                parents: parents.split_whitespace().count(),
                author: on_one_line(author.trim()),
                subject: subject(&message),
                name,
                commit,
                change: None,
                date,
                message,
                rest,
            });
        }
        Ok(commits)
    }

    /// `1a2b3c4 2024-01-31 Add a thing`. In jj, the commit follows the change:
    /// `qpvuntsm 1a2b3c4d5e6f 2024-01-31 Add a thing`, also if git was asked.
    fn line(&self) -> String {
        format!("{} {}", self.head(), self.title())
    }

    fn head(&self) -> String {
        if let Some(change) = &self.change {
            return format!("{change} {} {}", self.name, self.date);
        }
        // A name of git, or of a change with several commits, is the commit.
        if self.commit.starts_with(&self.name) || !self.recorded {
            return format!("{} {}", self.name, self.date);
        }
        let commit = self.commit.get(..SHORT_COMMIT).unwrap_or(&self.commit);
        format!("{} {commit} {}", self.name, self.date)
    }

    /// Why `head` leaves out the commit.
    fn unrecorded_note(&self) -> &'static str {
        match self.recorded {
            true => "",
            false => " | not recorded yet",
        }
    }

    fn title(&self) -> &str {
        match self.subject.as_str() {
            "" => "(no description)",
            subject => subject,
        }
    }

    /// The message without what is around it, and without addresses in lines
    /// such as `Signed-off-by: Name <name@example.com>`.
    fn message(&self) -> String {
        let lines = self.message.trim().lines().map(|line| {
            let line = without_address(line.trim_end());
            line.split('\t')
                .map(on_one_line)
                .collect::<Vec<_>>()
                .join("\t")
        });
        lines.collect::<Vec<_>>().join("\n")
    }
}

/// The first paragraph on one line, as git has it.
fn subject(message: &str) -> String {
    let lines = message.trim().lines().map(str::trim);
    let lines = lines.take_while(|line| !line.is_empty());
    on_one_line(&lines.collect::<Vec<_>>().join(" "))
}

fn without_address(line: &str) -> &str {
    let is_trailer = line.split_once(": ").is_some_and(|(key, _)| {
        !key.is_empty()
            && key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    });
    match line.rsplit_once(" <") {
        Some((before, address))
            if is_trailer && address.ends_with('>') && address.contains('@') =>
        {
            before
        }
        _ => line,
    }
}

impl Repository {
    /// Runs `git log`. `args` holds everything after its format.
    fn commits(&self, args: &[OsString], input: &[u8]) -> Result<Vec<Commit>, Error> {
        let mut all: Vec<&OsStr> = [
            "log",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-notes",
            "--encoding=UTF-8",
            "-z",
            FORMAT,
        ]
        .map(OsStr::new)
        .to_vec();
        all.extend(args.iter().map(OsString::as_os_str));
        let output = self.git(&all, input)?.checked("git")?;
        Commit::parse_all(&output.stdout, &self.shallow())
    }

    /// These commits, in any order.
    fn commits_of(&self, ids: &[String]) -> Result<Vec<Commit>, Error> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let args = ["--no-walk=unsorted", "--no-patch", "--stdin"].map(OsString::from);
        self.commits(&args, (ids.join("\n") + "\n").as_bytes())
    }

    /// Gives commits the names that jj has for them. Those that are not in
    /// `revset` are left out.
    fn name_by_jj(&self, commits: &mut Vec<Commit>, revset: Option<&str>) -> Result<(), Error> {
        let mut names = std::collections::HashMap::new();
        for group in commits.chunks(400) {
            let ids: Vec<&str> = group.iter().map(|commit| commit.commit.as_str()).collect();
            let ids = ids.join("|");
            let revset = match revset {
                Some(revset) => format!("({revset}) & ({ids})"),
                None => ids,
            };
            let known = self.jj_commits(&revset)?;
            names.extend(known.into_iter().map(|commit| (commit.id, commit.name)));
        }
        commits.retain_mut(|commit| match names.remove(&commit.commit) {
            Some(name) => {
                commit.name = name;
                true
            }
            None => false,
        });
        Ok(())
    }
}

/// What a commit did to a file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileChange {
    /// `A`, `D`, `M`, `R` and so on, as git has them.
    status: u8,
    path: PathBuf,
    old_path: PathBuf,
}

impl FileChange {
    /// From `--name-status -z`: the status, then one path or two.
    fn from_status(rest: &[u8]) -> Option<Self> {
        let rest = rest.strip_prefix(b"\0").unwrap_or(rest).trim_ascii_start();
        let mut fields = rest.split(|byte| *byte == 0);
        let status = *fields.next()?.first()?;
        let old_path = path_from_bytes(fields.next().filter(|path| !path.is_empty())?);
        let path = match status {
            b'R' | b'C' => path_from_bytes(fields.next()?),
            _ => old_path.clone(),
        };
        Some(Self {
            status,
            path,
            old_path,
        })
    }

    /// From the patch of `git log -L`, which only its first lines are needed of.
    /// It does not say that a file was renamed, apart from the names there.
    fn from_patch(rest: &[u8]) -> Option<Self> {
        let mut lines = rest.split(|byte| *byte == b'\n');
        lines.find(|line| line.starts_with(b"diff --git "))?;
        // Newer versions of git have more lines before these.
        let mut lines = lines.take_while(|line| !line.starts_with(b"@@"));
        let mut name = |label: &[u8]| lines.find_map(|line| line.strip_prefix(label));
        let old = side(name(b"--- ")?, b"a/");
        let new = side(name(b"+++ ")?, b"b/");
        let status = match (&old, &new) {
            (None, _) => b'A',
            (_, None) => b'D',
            (Some(old), Some(new)) if old != new => b'R',
            _ => b'M',
        };
        let path = new.or_else(|| old.clone())?;
        Some(Self {
            status,
            old_path: old.unwrap_or_else(|| path.clone()),
            path,
        })
    }
}

/// The name of one side of a patch. `None` for `/dev/null`.
fn side(name: &[u8], prefix: &[u8]) -> Option<PathBuf> {
    // Ends a name with a space in it.
    let name = name.strip_suffix(b"\t").unwrap_or(name);
    let name = patch::unquote(name);
    name.strip_prefix(prefix).map(path_from_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commits_are_taken_from_the_output_of_git() {
        let output = "|//|12|1|2024-01-31|A \x1b B|3 4|One\ntwo\n\nmore\n||\nM|a b||\
            |//|56|5|2024-01-30|C||||\nR100|old|new|";
        let output = output.replace('|', "\0");
        let commits = Commit::parse_all(output.as_bytes(), &["56".to_owned()]).unwrap();
        assert_eq!(commits[0].line(), "1 2024-01-31 One two");
        assert_eq!(commits[0].author, "A \\u{1b} B");
        assert_eq!(commits[0].parents, 2);
        assert_eq!(commits[0].message(), "One\ntwo\n\nmore");
        assert_eq!(commits[1].line(), "5 2024-01-30 (no description)");
        assert!(commits[1].shallow && !commits[0].shallow);
        let change = |commit: &Commit| FileChange::from_status(&commit.rest).unwrap();
        assert_eq!(change(&commits[0]).path.to_str(), Some("a b"));
        let renamed = change(&commits[1]);
        assert_eq!(renamed.status, b'R');
        assert_eq!(renamed.old_path.to_str(), Some("old"));
        assert_eq!(renamed.path.to_str(), Some("new"));
    }

    #[test]
    fn names_are_taken_from_the_patch_of_a_function() {
        let change = |old: &str, new: &str| {
            let patch =
                format!("\ndiff --git x\nindex 1..2\n--- {old}\n+++ {new}\n@@ -1 +1 @@\n-a\n+b\n");
            let change = FileChange::from_patch(patch.as_bytes()).unwrap();
            let shown = |path: &PathBuf| path.to_str().unwrap().to_owned();
            (change.status, shown(&change.old_path), shown(&change.path))
        };
        let expected = |status, old: &str, new: &str| (status, old.to_owned(), new.to_owned());
        assert_eq!(change("a/x", "b/x"), expected(b'M', "x", "x"));
        assert_eq!(change("a/x y\t", "b/z y\t"), expected(b'R', "x y", "z y"));
        assert_eq!(
            change("/dev/null", "\"b/q\\\"\""),
            expected(b'A', "q\"", "q\"")
        );
        assert_eq!(FileChange::from_patch(b""), None);
    }

    #[test]
    fn addresses_are_left_out_of_trailers_only() {
        for (line, shown) in [
            ("Signed-off-by: A B <a@b.c>", "Signed-off-by: A B"),
            ("Use Vec<a@b>", "Use Vec<a@b>"),
            ("see <a@b.c>", "see <a@b.c>"),
            ("Fixes: 12ab (\"x: y <z>\")", "Fixes: 12ab (\"x: y <z>\")"),
        ] {
            assert_eq!(without_address(line), shown);
        }
    }
}
