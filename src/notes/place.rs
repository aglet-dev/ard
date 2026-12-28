//! Repositories, and the paths of files in them.

use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::diff::vcs::normalized;
use crate::session::workspace;

/// Something that all worktrees of git and all workspaces of jj of one repository
/// have in common: where its commits are. Read from the files that say so, as
/// running git or jj takes time and can change something.
pub fn repository(top: &Path) -> Option<PathBuf> {
    let git = top.join(".git");
    if git.is_dir() {
        return real(&git);
    }
    if let Ok(link) = fs::read_to_string(&git) {
        let dir = top.join(link.strip_prefix("gitdir:")?.trim());
        // Only a worktree has it, and not a submodule.
        return match fs::read_to_string(dir.join("commondir")) {
            Ok(common) => real(&dir.join(common.trim())),
            Err(_) => real(&dir),
        };
    }
    let jj = top.join(".jj/repo");
    let repo = match jj.is_dir() {
        true => jj,
        false => top.join(".jj").join(fs::read_to_string(&jj).ok()?.trim()),
    };
    let store = repo.join("store");
    match fs::read_to_string(store.join("git_target")) {
        Ok(target) => real(&store.join(target.trim())),
        Err(_) => real(&repo),
    }
}

/// The directory that paths count from: the top of the repository that a directory
/// is in, or the directory itself.
pub fn top(dir: &Path) -> &Path {
    workspace(dir).unwrap_or(dir)
}

/// The path without symbolic links, as far as it exists.
pub fn whole(path: &Path) -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_default();
    let path = normalized(&cwd.join(path));
    let existing = path.ancestors().find_map(|dir| Some((dir, real(dir)?)));
    let Some((existing, whole)) = existing else {
        return path;
    };
    match path.strip_prefix(existing) {
        Ok(rest) if !rest.as_os_str().is_empty() => whole.join(rest),
        _ => whole,
    }
}

fn real(path: &Path) -> Option<PathBuf> {
    let real = path.canonicalize().ok()?;
    Some(
        match real.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
            Some(plain) if cfg!(windows) && !plain.starts_with("UNC") => plain.into(),
            _ => real,
        },
    )
}

/// The path as every command takes it here: from the current directory, if that is
/// in the same repository.
pub fn shown(root: &Path, path: &Path) -> PathBuf {
    let file = root.join(path);
    let cwd = whole(Path::new("."));
    if !cwd.starts_with(root) {
        return file;
    }
    let shared = cwd.components().zip(file.components());
    let shared = shared.take_while(|(a, b)| a == b).count();
    let up = cwd.components().skip(shared).map(|_| Component::ParentDir);
    up.chain(file.components().skip(shared)).collect()
}
