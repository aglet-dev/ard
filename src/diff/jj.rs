//! Asks `jj diff`.
//!
//! jj records the working copy as a commit before it compares it. With
//! `--no-integrate-operation` it does so on the side: the operation log, the
//! commits that `jj log` shows and the files stay as they are.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::patch::{self, FilePatch, Op};
use super::vcs::{Change, Found, Root, Status, failure, in_calls, path_from_bytes, run, usage};
use crate::elsewhere::called_in;
use crate::model::Error;
use crate::resume::command_line;

pub const ON_THE_SIDE: &str = "--no-integrate-operation";
/// Makes jj take the working copy as it last recorded it.
pub const AS_RECORDED: &str = "--ignore-working-copy";
/// Told if jj refuses to look at the working copy.
pub const STALE: &str = "jj has not taken in the last change of this repository, such as a commit \
     made with git";

pub struct Jj {
    root: Root,
    /// The options that say what to compare.
    revisions: Vec<OsString>,
    /// Take the working copy as jj last recorded it, and write nothing at all.
    ignores_working_copy: bool,
    /// The operation that recorded the working copy. Later calls look at the
    /// same state, and need not record it again.
    operation: Option<String>,
}

impl Jj {
    pub fn new(root: &Root, revisions: Vec<OsString>, ignores_working_copy: bool) -> Self {
        Self {
            root: root.clone(),
            revisions,
            ignores_working_copy,
            operation: None,
        }
    }

    /// The first parent of the working copy, as far as jj has recorded it, and
    /// whether only jj can tell what changed since: there are more parents, or
    /// a conflict in one.
    pub fn parents(&self) -> Option<(String, bool)> {
        let template = r#"commit_id ++ " " ++ conflict ++ "\n""#;
        let args = [
            "--no-pager",
            "--color=never",
            AS_RECORDED,
            "log",
            "--no-graph",
            "--revisions=@-",
            "--template",
            template,
        ];
        let output = run("jj", &args, &self.root).ok()?;
        let output = String::from_utf8_lossy(&output.stdout).into_owned();
        // The first parent is the one that Git has checked out, but the log has
        // an order of its own.
        let lines: Vec<&str> = output.lines().collect();
        match &lines[..] {
            [one] => {
                let (id, conflict) = one.split_once(' ')?;
                Some((id.to_owned(), conflict == "true"))
            }
            _ => {
                let first = self.first_parent()?;
                Some((first, true))
            }
        }
    }

    fn first_parent(&self) -> Option<String> {
        let args = [
            "--no-pager",
            "--color=never",
            AS_RECORDED,
            "log",
            "--no-graph",
            "--revisions=@",
            "--template",
            r#"parents.map(|parent| parent.commit_id()).join("\n")"#,
        ];
        let output = run("jj", &args, &self.root).ok()?;
        let output = String::from_utf8_lossy(&output.stdout).into_owned();
        output.lines().next().map(str::to_owned)
    }

    fn diff(&self, options: &[&str], filesets: &[String]) -> Result<(Vec<u8>, String), Error> {
        let mut args: Vec<OsString> = vec!["--no-pager".into(), "--color=never".into()];
        match &self.operation {
            _ if self.ignores_working_copy => args.push(AS_RECORDED.into()),
            Some(operation) => args.push(format!("--at-operation={operation}").into()),
            None => args.push(ON_THE_SIDE.into()),
        }
        args.push("--config=diff.git.show-path-prefix=true".into());
        args.push("diff".into());
        args.extend(options.iter().map(OsString::from));
        args.extend(self.revisions.iter().cloned());
        args.push("--".into());
        args.extend(filesets.iter().map(OsString::from));
        match run("jj", &args, &self.root) {
            Ok(output) => Ok((output.stdout, output.stderr)),
            Err(failed) => Err(explained(failed.into(), &self.root)),
        }
    }

    pub fn list(&mut self, target: Option<&Path>) -> Result<Vec<Change>, Error> {
        let target = target.filter(|path| !path.as_os_str().is_empty());
        let filesets: Vec<String> = match target {
            Some(path) => vec![fileset("root", path)?],
            None => Vec::new(),
        };
        let (output, notes) = self.diff(&["--git", "--context=0"], &filesets)?;
        if self.operation.is_none() {
            self.operation = operation_in(&notes);
        }
        let mut changes: Vec<Change> = patch::parse(&output, false)
            .into_iter()
            .map(|patch| Change {
                status: match () {
                    () if patch.is_new => Status::Added,
                    () if patch.is_deleted => Status::Deleted,
                    () if patch.is_copy => Status::Copied,
                    () if patch.old_path != patch.path => Status::Renamed,
                    () => Status::Modified,
                },
                counts: (!patch.is_binary)
                    .then(|| (patch.count(Op::Added), patch.count(Op::Removed))),
                is_binary: patch.is_binary,
                old_mode: patch.old_mode,
                new_mode: patch.new_mode,
                path: patch.path,
                old_path: patch.old_path,
                is_conflict: false,
                is_untracked: false,
            })
            .collect();
        if !changes.is_empty() {
            let template = r#"--template=if(target.conflict(), path ++ "\n")"#;
            let (output, _) = self.diff(&[template], &filesets)?;
            let conflicts: HashSet<PathBuf> = output
                .split(|byte| *byte == b'\n')
                .map(path_from_bytes)
                .collect();
            for change in &mut changes {
                change.is_conflict = conflicts.contains(&change.path);
            }
        }
        Ok(changes)
    }

    pub fn fetch(
        &self,
        changes: &[&Change],
        context: usize,
    ) -> Result<Vec<Option<FilePatch>>, Error> {
        let filesets: Result<Vec<String>, Error> = changes
            .iter()
            .map(|change| fileset("root-file", &change.path))
            .collect();
        let context = format!("--context={context}");
        let mut patches: HashMap<PathBuf, FilePatch> = HashMap::new();
        for group in in_calls(&filesets?, |fileset| fileset.len() + 4) {
            let (output, _) = self.diff(&["--git", &context], group)?;
            for patch in patch::parse(&output, false) {
                patches.insert(patch.path.clone(), patch);
            }
        }
        Ok(changes
            .iter()
            .map(|change| patches.remove(&change.path))
            .collect())
    }
}

/// `root:"dir/a b.rs"`, which stands for that path and nothing else.
pub fn fileset(kind: &str, path: &Path) -> Result<String, Error> {
    let Some(text) = path.to_str() else {
        return Err(usage(format!(
            "jj takes only paths in UTF-8, unlike '{}'",
            path.display()
        )));
    };
    let mut quoted = String::new();
    for c in text.chars() {
        match c {
            '"' | '\\' if !(cfg!(windows) && c == '\\') => quoted.extend(['\\', c]),
            '\\' => quoted.push('/'),
            '\n' => quoted += "\\n",
            '\t' => quoted += "\\t",
            '\r' => quoted += "\\r",
            _ => quoted.push(c),
        }
    }
    Ok(format!("{kind}:\"{quoted}\""))
}

/// jj names the operation it left out of its log:
/// `Snapshot operation left uncommitted because ... was requested: 0cd51e6cfb47`.
/// Without it, every call records the working copy again.
pub fn operation_in(notes: &str) -> Option<String> {
    let line = notes
        .lines()
        .rev()
        .find(|line| line.contains(ON_THE_SIDE))?;
    let id = line.rsplit(' ').next()?;
    let is_id = id.len() >= 8 && id.bytes().all(|byte| byte.is_ascii_hexdigit());
    is_id.then(|| id.to_owned())
}

pub fn explained(error: Error, root: &Root) -> Error {
    if error.message.contains(ON_THE_SIDE) && error.message.contains("unexpected argument") {
        return failure("jj 0.41 or newer is needed: older ones cannot compare without recording");
    }
    if error.message.contains("working copy is stale") {
        // It has to be told where, if the caller is in another repository.
        let is_here = Found::on_disk(&called_in()).is_some_and(|here| *here.root == **root);
        let mut command: Vec<OsString> = vec!["jj".into(), "status".into()];
        if !is_here {
            command.splice(1..1, ["-R".into(), root.as_os_str().to_owned()]);
        }
        let command = command_line(&command).unwrap_or_default();
        return failure(format!(
            "{STALE}; run '{command}' once, then repeat this command"
        ));
    }
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_operation_is_found_in_what_jj_says() {
        let notes = "Reset the working copy parent to the new Git HEAD.\n\
            Snapshot operation left uncommitted because --no-integrate-operation was requested: 0cd51e6cfb47\n";
        assert_eq!(operation_in(notes).as_deref(), Some("0cd51e6cfb47"));
        assert_eq!(operation_in(""), None);
        assert_eq!(
            operation_in("--no-integrate-operation was requested\n"),
            None
        );
    }

    #[test]
    fn filesets_stand_for_one_path() {
        let of = |path| fileset("root-file", Path::new(path)).unwrap();
        assert_eq!(of("a b/x*(1).rs"), r#"root-file:"a b/x*(1).rs""#);
        assert_eq!(of("q\"t"), r#"root-file:"q\"t""#);
    }
}
