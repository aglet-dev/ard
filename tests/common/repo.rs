//! Repositories of git and jj, made for one test each.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use super::directory;

/// A repository, and settings that keep those of the developer out.
pub struct Repo {
    pub root: PathBuf,
}

impl Repo {
    pub fn empty(name: &str) -> Self {
        Self {
            root: directory(&format!("repo_{name}")),
        }
    }

    pub fn git(name: &str) -> Self {
        let repo = Self::empty(name);
        repo.run("git", &["init", "--quiet", "--initial-branch=main"]);
        repo
    }

    /// `None` where jj is missing. CI sets the variable where it must not be.
    pub fn jj(name: &str, option: &str) -> Option<Self> {
        let version = Command::new("jj").arg("--version").output();
        if version.is_err() {
            assert!(
                std::env::var_os("ARD_TEST_NEEDS_JJ").is_none(),
                "jj is missing"
            );
            eprintln!("SKIPPED: jj is not installed, so nothing was tested here");
            return None;
        }
        let repo = Self::empty(name);
        repo.run("jj", &["git", "init", option]);
        Some(repo)
    }

    pub fn isolate(&self, command: &mut Command) {
        let beside = self.root.with_extension("config");
        fs::write(&beside, "").unwrap();
        // Otherwise a commit starts maintenance in the background, whose lock
        // comes and goes while a test looks at the files.
        let of_git = self.root.with_extension("gitconfig");
        fs::write(&of_git, "[maintenance]\n\tauto = false\n[gc]\n\tauto = 0\n").unwrap();
        for role in ["AUTHOR", "COMMITTER"] {
            command.env(format!("GIT_{role}_NAME"), "Test");
            command.env(format!("GIT_{role}_EMAIL"), "test@example.com");
        }
        command
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", &of_git)
            .env("JJ_CONFIG", &beside)
            .env("JJ_USER", "Test")
            .env("JJ_EMAIL", "test@example.com")
            .env_remove("GIT_DIR")
            .stdin(Stdio::null());
    }

    pub fn call(&self, program: &str, args: &[&str]) -> Output {
        let mut command = Command::new(program);
        command.args(args).current_dir(&self.root);
        self.isolate(&mut command);
        command.output().unwrap()
    }

    /// Runs a tool that must succeed and returns its standard output.
    pub fn run(&self, program: &str, args: &[&str]) -> String {
        let output = self.call(program, args);
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{program} {args:?}: {errors}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    pub fn write(&self, name: &str, content: impl AsRef<[u8]>) {
        let path = self.root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
}

/// Every file below, with its size and time of change.
pub fn state(dir: &Path) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let metadata = fs::symlink_metadata(&path).unwrap();
        if metadata.is_dir() {
            found.extend(state(&path));
        } else {
            found.push((path, metadata.len(), metadata.modified().unwrap()));
        }
    }
    found.sort();
    found
}

/// What a user sees of a jj repository: its operations and commits.
pub fn jj_state(repo: &Repo) -> String {
    let look = |args: &[&str]| {
        let quiet = ["--no-pager", "--ignore-working-copy"];
        repo.run("jj", &[&quiet, args].concat())
    };
    let ids = "--template=commit_id ++ \"\\n\"";
    look(&["op", "log", "--no-graph", "--template=id ++ \"\\n\""])
        + &look(&["log", "--no-graph", "--revisions=all()", ids])
}
