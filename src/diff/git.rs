//! Asks `git diff`. Nothing here changes the repository.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::thread;

use super::patch::{self, FilePatch};
use super::vcs::{Change, Failure, Status, call, failure, in_calls, path_from_bytes, run};
use crate::model::Error;

/// Git takes a file with a NUL byte this early as binary.
const BINARY_CHECK_BYTES: usize = 8000;
/// A larger untracked file is not read: `ard read` serves it better.
const MAX_UNTRACKED_BYTES: u64 = 10 * 1024 * 1024;

const MODE_FILE: u32 = 0o100_644;
const MODE_SYMLINK: u32 = 0o120_000;
pub const MODE_SUBMODULE: u32 = 0o160_000;

/// Settings of the user that would change what is parsed here.
pub const SETTINGS: [&str; 8] = [
    // Without it, `git diff` writes to the index.
    "diff.autoRefreshIndex=false",
    "core.quotePath=false",
    "diff.relative=false",
    "diff.noprefix=false",
    "diff.mnemonicPrefix=false",
    "diff.interHunkContext=0",
    "diff.suppressBlankEmpty=false",
    "diff.submodule=short",
];

pub struct Git {
    root: PathBuf,
    /// What `git diff` is asked to compare.
    revisions: Vec<OsString>,
    /// Files that are not tracked yet belong to the change.
    to_working_tree: bool,
}

impl Git {
    pub fn new(root: &Path, revisions: Vec<OsString>, to_working_tree: bool) -> Self {
        Self {
            root: root.to_owned(),
            revisions,
            to_working_tree,
        }
    }

    /// The commit that is checked out, or `None` before the first one.
    pub fn head(&self) -> Result<Option<String>, Failure> {
        let args = ["rev-parse", "--quiet", "--verify", "HEAD^{commit}"];
        let output = call("git", &args, &self.root)?;
        if output.is_success {
            let id = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            return Ok(Some(id));
        }
        // Silent for a missing commit. Anything else has a message.
        if output.stderr.trim().is_empty() {
            return Ok(None);
        }
        run("git", &args, &self.root).map(|_| None)
    }

    /// How many commits a revision or range stands for; 0 if it is neither.
    pub fn sides(&self, arg: &OsStr) -> Result<usize, Error> {
        let args = [OsStr::new("rev-parse"), OsStr::new("--revs-only"), arg];
        let output = call("git", &args, &self.root)?;
        let lines = output.stdout.split(|byte| *byte == b'\n');
        Ok(lines.filter(|line| !line.is_empty()).count())
    }

    /// Its name depends on the hash function of the repository.
    pub fn empty_tree(&self) -> Result<String, Error> {
        let args = ["hash-object", "-t", "tree", "--stdin"];
        let output = run("git", &args, &self.root)?;
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    fn diff(&self, options: &[&str], paths: &[&Path]) -> Result<Vec<u8>, Error> {
        let mut args: Vec<&OsStr> = Vec::new();
        for setting in &SETTINGS {
            args.extend([OsStr::new("-c"), OsStr::new(setting)]);
        }
        let fixed = [
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--src-prefix=a/",
            "--dst-prefix=b/",
        ];
        args.extend(fixed.iter().chain(options).map(OsStr::new));
        args.extend(self.revisions.iter().map(OsString::as_os_str));
        args.push(OsStr::new("--"));
        args.extend(paths.iter().map(|path| path.as_os_str()));
        Ok(run("git", &args, &self.root)?.stdout)
    }

    fn ls_files(&self, options: &[&str], target: Option<&Path>) -> Result<Vec<PathBuf>, Error> {
        let mut args: Vec<&OsStr> = vec![OsStr::new("ls-files"), OsStr::new("-z")];
        args.extend(options.iter().map(OsStr::new));
        args.push(OsStr::new("--"));
        args.extend(target.map(Path::as_os_str));
        let output = run("git", &args, &self.root)?;
        Ok(fields(&output.stdout)
            .map(|field| {
                // `--unmerged` puts more before the path.
                let tab = field.iter().position(|byte| *byte == b'\t');
                let tab = tab.filter(|_| options.contains(&"--unmerged"));
                path_from_bytes(tab.map_or(field, |tab| &field[tab + 1..]))
            })
            .collect())
    }

    /// Tracked files in the order of Git, then those not tracked yet.
    pub fn list(&self, target: Option<&Path>) -> Result<Vec<Change>, Error> {
        let target = target.filter(|path| !path.as_os_str().is_empty());
        let paths: Vec<&Path> = target.into_iter().collect();
        let (tracked, untracked, unmerged) = thread::scope(|scope| {
            let untracked = scope.spawn(|| match self.to_working_tree {
                true => self.ls_files(&["--others", "--exclude-standard"], target),
                false => Ok(Vec::new()),
            });
            let unmerged = scope.spawn(|| match self.to_working_tree {
                true => self.ls_files(&["--unmerged"], target),
                false => Ok(Vec::new()),
            });
            let options = ["--raw", "--no-abbrev", "--numstat", "-z", "--find-renames"];
            let tracked = self.diff(&options, &paths);
            let joined = "listing files does not panic";
            (
                tracked,
                untracked.join().expect(joined),
                unmerged.join().expect(joined),
            )
        });
        let (mut changes, unhashed) = parse_list(&tracked?)?;
        self.drop_unchanged(&mut changes, &unhashed)?;
        let unmerged: HashSet<PathBuf> = unmerged?.into_iter().collect();
        for change in &mut changes {
            change.is_conflict |= unmerged.contains(&change.path);
        }
        changes.extend(untracked?.into_iter().map(|path| Change {
            status: Status::Added,
            old_path: path.clone(),
            path,
            old_mode: 0,
            new_mode: MODE_FILE,
            counts: None,
            is_binary: false,
            is_conflict: false,
            is_untracked: true,
        }));
        Ok(changes)
    }

    /// Drops files that were written again with the same content. Git tells that
    /// by the lines, which a binary file does not have.
    fn drop_unchanged(
        &self,
        changes: &mut Vec<Change>,
        unhashed: &HashMap<PathBuf, String>,
    ) -> Result<(), Error> {
        let suspects: Vec<PathBuf> = changes
            .iter()
            .filter(|change| change.is_binary && change.old_mode == change.new_mode)
            .filter(|change| unhashed.contains_key(&change.path))
            .map(|change| change.path.clone())
            .collect();
        let mut unchanged: HashSet<&PathBuf> = HashSet::new();
        for group in in_calls(&suspects, |path| path.as_os_str().len() + 3) {
            let mut args = vec![OsStr::new("hash-object"), OsStr::new("--")];
            args.extend(group.iter().map(|path| path.as_os_str()));
            let output = run("git", &args, &self.root)?;
            let hashes = String::from_utf8_lossy(&output.stdout).into_owned();
            let same = group.iter().zip(hashes.lines());
            let same = same.filter(|(path, hash)| unhashed[*path] == *hash);
            unchanged.extend(same.map(|(path, _)| path));
        }
        changes.retain(|change| !unchanged.contains(&change.path));
        Ok(())
    }

    pub fn fetch(
        &self,
        changes: &[&Change],
        context: usize,
    ) -> Result<Vec<Option<FilePatch>>, Error> {
        let mut patches = self.fetch_tracked(changes, context)?;
        Ok(changes
            .iter()
            .map(|change| match change.is_untracked {
                true => self.read_untracked(&change.path),
                false => patches.remove(&(change.old_path.as_path(), change.path.as_path())),
            })
            .collect())
    }

    fn fetch_tracked<'a>(
        &self,
        changes: &[&'a Change],
        context: usize,
    ) -> Result<HashMap<(&'a Path, &'a Path), FilePatch>, Error> {
        let context = format!("--unified={context}");
        let tracked = changes.iter().filter(|change| !change.is_untracked);
        let (moved, in_place): (Vec<&Change>, Vec<&Change>) =
            tracked.partition(|change| change.old_path != change.path);
        let mut patches = HashMap::new();
        let mut add = |group: &[&'a Change], renames: &str| -> Result<(), Error> {
            let mut paths: Vec<&Path> = Vec::new();
            for change in group {
                paths.push(&change.path);
                if change.old_path != change.path {
                    paths.push(&change.old_path);
                }
            }
            let output = self.diff(&["--patch", &context, renames], &paths)?;
            let mut found: HashMap<(PathBuf, PathBuf), FilePatch> = patch::parse(&output, true)
                .into_iter()
                .map(|patch| ((patch.old_path.clone(), patch.path.clone()), patch))
                .collect();
            for change in group {
                let key = (change.old_path.clone(), change.path.clone());
                if let Some(patch) = found.remove(&key) {
                    patches.insert((change.old_path.as_path(), change.path.as_path()), patch);
                }
            }
            Ok(())
        };
        let length = |change: &&Change| {
            change.path.as_os_str().len() + change.old_path.as_os_str().len() + 6
        };
        for group in in_calls(&in_place, length) {
            add(group, "--no-renames")?;
        }
        // Among several files Git might pair others, so each pair is asked for
        // by itself.
        for change in &moved {
            add(&[change], "--find-renames=1%")?;
        }
        Ok(patches)
    }

    /// Git shows no diff of an untracked file. `None` if it cannot be read, or
    /// if it is too large to be of use here.
    fn read_untracked(&self, path: &Path) -> Option<FilePatch> {
        let on_disk = self.root.join(path);
        let metadata = fs::symlink_metadata(&on_disk).ok()?;
        let mut mode = MODE_FILE;
        let content = if metadata.is_symlink() {
            mode = MODE_SYMLINK;
            fs::read_link(&on_disk)
                .ok()?
                .into_os_string()
                .into_encoded_bytes()
        } else if metadata.is_file() && metadata.len() <= MAX_UNTRACKED_BYTES {
            let mut content = Vec::new();
            let file = fs::File::open(&on_disk);
            file.and_then(|file| file.take(MAX_UNTRACKED_BYTES).read_to_end(&mut content))
                .ok()?;
            content
        } else {
            return None;
        };
        let start = &content[..content.len().min(BINARY_CHECK_BYTES)];
        let is_binary = start.contains(&0);
        let mut patch = FilePatch::all_new(path.into(), if is_binary { b"" } else { &content });
        patch.is_binary = is_binary;
        patch.new_mode = mode;
        Some(patch)
    }
}

fn fields(output: &[u8]) -> impl Iterator<Item = &[u8]> {
    let fields = output.split(|byte| *byte == 0);
    fields.filter(|field| !field.is_empty())
}

/// Reads `--raw --numstat -z`: first all files with mode and status, then all
/// with the number of lines. Also returns the old hashes of modified files whose
/// new content Git has not hashed: some may be the same as before.
fn parse_list(output: &[u8]) -> Result<(Vec<Change>, HashMap<PathBuf, String>), Error> {
    let unexpected = || failure("git: unexpected output of 'git diff --raw --numstat'");
    let mut changes: Vec<Change> = Vec::new();
    let mut by_path: HashMap<PathBuf, usize> = HashMap::new();
    let mut unhashed = HashMap::new();
    let mut with_lines: HashSet<usize> = HashSet::new();
    let mut fields = output.split(|byte| *byte == 0);
    while let Some(field) = fields.next() {
        if field.is_empty() {
            continue;
        }
        if field.starts_with(b"::") {
            return Err(failure(
                "git: a merge has several parents; compare it with one, as in 'ard diff M^1 M'",
            ));
        }
        if let Some(raw) = field.strip_prefix(b":") {
            let raw = String::from_utf8_lossy(raw);
            let raw: Vec<&str> = raw.split(' ').collect();
            let [old_mode, new_mode, old_hash, new_hash, status] = raw[..] else {
                return Err(unexpected());
            };
            let mode = |text| u32::from_str_radix(text, 8).unwrap_or_default();
            let path = path_from_bytes(fields.next().ok_or_else(unexpected)?);
            let (kind, two_paths) = match status.as_bytes().first() {
                Some(b'A') => (Status::Added, false),
                Some(b'D') => (Status::Deleted, false),
                Some(b'R') => (Status::Renamed, true),
                Some(b'C') => (Status::Copied, true),
                _ => (Status::Modified, false),
            };
            let old_path = path.clone();
            let path = if two_paths {
                path_from_bytes(fields.next().ok_or_else(unexpected)?)
            } else {
                path
            };
            let is_conflict = status == "U";
            if let Some(known) = by_path.get(&path) {
                changes[*known].is_conflict |= is_conflict;
                continue;
            }
            if kind == Status::Modified && new_hash.bytes().all(|byte| byte == b'0') {
                unhashed.insert(path.clone(), old_hash.to_owned());
            }
            by_path.insert(path.clone(), changes.len());
            changes.push(Change {
                status: kind,
                path,
                old_path,
                old_mode: mode(old_mode),
                new_mode: mode(new_mode),
                counts: Some((0, 0)),
                is_binary: false,
                is_conflict,
                is_untracked: false,
            });
            continue;
        }
        let mut parts = field.splitn(3, |byte| *byte == b'\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(unexpected());
        };
        let path = if path.is_empty() {
            fields.next();
            fields.next().ok_or_else(unexpected)?
        } else {
            path
        };
        let Some(index) = by_path.get(&path_from_bytes(path)) else {
            continue;
        };
        let change = &mut changes[*index];
        let number = |text: &[u8]| String::from_utf8_lossy(text).parse().ok();
        change.counts = number(added).zip(number(removed));
        change.is_binary = change.counts.is_none();
        with_lines.insert(*index);
    }
    // Without lines and with the same mode, only the time of writing differs.
    let is_same = |index: usize, change: &Change| {
        change.status == Status::Modified
            && change.old_mode == change.new_mode
            && !change.is_conflict
            && !with_lines.contains(&index)
    };
    let mut index = 0;
    changes.retain(|change| {
        index += 1;
        !is_same(index - 1, change)
    });
    Ok((changes, unhashed))
}

/// Whether the path names something, which an error message depends on.
pub fn exists(path: &Path) -> bool {
    !matches!(fs::symlink_metadata(path), Err(error) if error.kind() == io::ErrorKind::NotFound)
}
