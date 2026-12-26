//! Asks git and jj about commits. Nothing here changes the repository.
//!
//! jj keeps its commits in a store of git, so git walks the history for both.
//! What jj alone knows are its revisions, and the names it has for commits.

use std::cell::{OnceCell, RefCell};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use super::Commit;
use crate::diff::git;
use crate::diff::jj::{ON_THE_SIDE, explained, operation_in};
use crate::diff::vcs::{Failure, Found, Output, Places, call_with, failure, usage};
use crate::model::Error;

/// Settings of the user that would change what git prints here, besides those
/// that `ard diff` turns off.
const SETTINGS: [&str; 7] = [
    "core.abbrev=auto",
    "log.showSignature=false",
    "log.follow=false",
    "log.showRoot=true",
    "diff.algorithm=myers",
    "blame.ignoreRevsFile=",
    "blame.markIgnoredLines=false",
];

/// Characters of a name that is no longer than it has to be.
const SHORT_CHANGE: usize = 8;
pub(crate) const SHORT_COMMIT: usize = 12;
/// Makes jj take the working copy as it last recorded it.
const AS_RECORDED: &str = "--ignore-working-copy";

pub(crate) struct Repository {
    pub places: Places,
    pub root: PathBuf,
    pub has_git: bool,
    pub has_jj: bool,
    /// Where jj keeps its commits, if git does not have them itself.
    store: OnceCell<PathBuf>,
    /// The operation of jj that recorded the working copy, for later calls.
    operation: RefCell<Option<String>>,
    /// Leave the files of the working copy alone, and what jj has of them as it is.
    pub ignores_working_copy: bool,
}

/// A commit as jj knows it.
#[derive(Debug, Clone)]
pub(crate) struct JjCommit {
    /// In the store of git.
    pub id: String,
    /// What to call it: `@`, its change or, if that stands for several, itself.
    pub name: String,
}

impl JjCommit {
    pub fn is_working_copy(&self) -> bool {
        self.name == "@"
    }
}

impl Repository {
    /// The one that the current directory belongs to.
    pub fn here() -> Result<Self, Error> {
        let cwd = std::env::current_dir()
            .map_err(|error| failure(format!("cannot tell the current directory: {error}")))?;
        let found = Found::above(&cwd)?;
        Ok(Self {
            places: Places::new(&found.root, &cwd),
            root: found.root,
            has_git: found.has_git,
            has_jj: found.has_jj,
            store: OnceCell::new(),
            operation: RefCell::new(None),
            ignores_working_copy: false,
        })
    }

    /// Runs git. The commits of jj are found in any case.
    pub fn git(&self, args: &[impl AsRef<OsStr>], input: &[u8]) -> Result<Output, Failure> {
        let mut all: Vec<OsString> = Vec::new();
        if !self.has_git {
            let mut store = OsString::from("--git-dir=");
            store.push(self.store()?);
            all.push(store);
        }
        for setting in git::SETTINGS.iter().chain(&SETTINGS) {
            all.extend(["-c".into(), setting.into()]);
        }
        all.extend(args.iter().map(OsString::from));
        call_with("git", &all, &self.root, input)
    }

    /// Like `git`, for a call that has to succeed.
    pub fn run_git(&self, args: &[impl AsRef<OsStr>]) -> Result<Vec<u8>, Error> {
        Ok(self.git(args, &[])?.checked("git")?.stdout)
    }

    fn store(&self) -> Result<&Path, Failure> {
        if let Some(store) = self.store.get() {
            return Ok(store);
        }
        let args = ["--no-pager", AS_RECORDED, "git", "root"];
        let output = call_with("jj", &args, &self.root, &[])?.checked("jj")?;
        let root = String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_owned();
        Ok(self.store.get_or_init(|| root.into()))
    }

    /// Runs a command of jj that has to succeed. The first one records the
    /// working copy on the side, as for `ard diff`, unless it is to be ignored.
    pub fn jj(&self, args: &[impl AsRef<OsStr>]) -> Result<Vec<u8>, Error> {
        let mut all: Vec<OsString> = vec!["--no-pager".into(), "--color=never".into()];
        all.push(match &*self.operation.borrow() {
            _ if self.ignores_working_copy => AS_RECORDED.into(),
            Some(operation) => format!("--at-operation={operation}").into(),
            None => ON_THE_SIDE.into(),
        });
        all.extend(args.iter().map(OsString::from));
        let output = call_with("jj", &all, &self.root, &[])?.checked("jj");
        let output = output.map_err(|failed| explained(failed.into()))?;
        let mut operation = self.operation.borrow_mut();
        if operation.is_none() && !self.ignores_working_copy {
            *operation = operation_in(&output.stderr);
        }
        Ok(output.stdout)
    }

    /// The template of jj that prints the name of a commit.
    pub fn name_template() -> String {
        format!(
            "if(current_working_copy, \"@\", if(divergent || hidden, \
             commit_id.shortest({SHORT_COMMIT}), change_id.shortest({SHORT_CHANGE})))"
        )
    }

    /// The commits of a revset, newest first.
    pub fn jj_commits(&self, revset: &str) -> Result<Vec<JjCommit>, Error> {
        let template = format!("commit_id ++ \" \" ++ {} ++ \"\\n\"", Self::name_template());
        let output = self.jj(&["log", "--no-graph", "-r", revset, "-T", &template])?;
        let output = String::from_utf8_lossy(&output).into_owned();
        let commits = output.lines().filter_map(|line| {
            let (id, name) = line.split_once(' ')?;
            Some(JjCommit {
                id: id.to_owned(),
                name: name.to_owned(),
            })
        });
        Ok(commits.collect())
    }

    /// Marks the commits that exist only on the side. If files have changed, jj
    /// makes another commit of the working copy each time it looks, so the name
    /// of this one is of no use to anybody.
    pub fn mark_unrecorded<'a>(
        &self,
        commits: impl Iterator<Item = &'a mut Commit>,
    ) -> Result<(), Error> {
        let mut commits: Vec<&mut Commit> = commits.collect();
        let is_on_the_side = self.operation.borrow().is_some();
        // jj 0.41 does not tell that it recorded something.
        let may_be = is_on_the_side || commits.iter().any(|commit| commit.name == "@");
        if self.ignores_working_copy || !may_be {
            return Ok(());
        }
        for group in commits.chunks_mut(400) {
            let ids: Vec<String> = group
                .iter()
                .map(|commit| format!("present({})", commit.commit))
                .collect();
            let revset = ids.join("|");
            let template = "commit_id ++ \"\\n\"";
            let args = [
                "--no-pager",
                "--color=never",
                AS_RECORDED,
                "log",
                "--no-graph",
                "-r",
                &revset,
                "-T",
                template,
            ];
            let output = call_with("jj", &args, &self.root, &[])?.checked("jj")?;
            let output = String::from_utf8_lossy(&output.stdout);
            let recorded: HashSet<&str> = output.lines().collect();
            for commit in group {
                commit.recorded = recorded.contains(commit.commit.as_str());
            }
        }
        Ok(())
    }

    /// The one commit that a revset stands for.
    pub fn jj_commit(&self, revset: &str) -> Result<JjCommit, Error> {
        let mut commits = self.jj_commits(revset)?;
        match commits.len() {
            1 => Ok(commits.remove(0)),
            0 => Err(usage(format!("no revision of jj is in '{revset}'"))),
            count => Err(usage(format!(
                "'{revset}' stands for {count} revisions of jj, and one is needed here"
            ))),
        }
    }

    /// The full names of what a revision or range of git stands for, with `^`
    /// before those that are left out. Empty if it is neither.
    pub fn git_objects(&self, revision: &OsStr) -> Result<Vec<String>, Error> {
        if revision.as_encoded_bytes().starts_with(b"-") {
            return Ok(Vec::new());
        }
        let args = [OsStr::new("rev-parse"), OsStr::new("--revs-only"), revision];
        let output = self.git(&args, &[])?;
        let output = String::from_utf8_lossy(&output.stdout).into_owned();
        Ok(output.lines().map(str::to_owned).collect())
    }

    /// Commits whose parents exist, but were not fetched.
    pub fn shallow(&self) -> Vec<String> {
        let args = ["rev-parse", "--git-path", "shallow"];
        let Ok(output) = self.run_git(&args) else {
            return Vec::new();
        };
        let path = crate::diff::vcs::path_from_bytes(output.trim_ascii_end());
        let list = std::fs::read_to_string(self.root.join(path)).unwrap_or_default();
        list.lines().map(str::to_owned).collect()
    }

    /// The repository of a file in a submodule, or in another one inside of this.
    pub fn is_elsewhere(&self, file: &Path) -> Option<PathBuf> {
        let dirs = file.ancestors().skip(1);
        let mut dirs = dirs.take_while(|dir| !dir.as_os_str().is_empty());
        dirs.find(|dir| self.places.on_disk(dir).join(".git").exists())
            .map(Path::to_owned)
    }
}
