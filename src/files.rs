//! Lists the files of a directory tree, the same ones for every command.

use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use ignore::WalkBuilder;

/// More threads than this get in each other's way when opening files.
pub(crate) const MAX_THREADS: usize = 12;

/// Files that are left out unless asked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Filter {
    /// Take the files that ignore rules exclude, too.
    pub no_ignore: bool,
    pub hidden: bool,
}

impl Filter {
    /// The options that ask for it.
    pub(crate) fn options(self) -> impl Iterator<Item = &'static str> {
        let ignored = self.no_ignore.then_some("--no-ignore");
        ignored.into_iter().chain(self.hidden.then_some("--hidden"))
    }
}

/// Files in path order: the entries of a directory sorted by name, each
/// directory in the place of its name. Symbolic links are not followed.
///
/// Ignore rules hold as in git, and also outside a repository. Git's own
/// directory never has what is looked for, so asking for hidden files alone
/// does not include it.
pub(crate) fn walk(root: &Path, filter: Filter) -> WalkBuilder {
    let mut builder = WalkBuilder::new(root);
    builder
        .standard_filters(!filter.no_ignore)
        .hidden(!filter.hidden)
        .require_git(false);
    if !filter.no_ignore {
        builder.filter_entry(|entry| entry.file_name() != ".git");
    }
    builder
}

/// Below `.` there is `./src/a.rs`, which is written `src/a.rs`.
pub(crate) fn shown_path(path: &Path) -> &Path {
    path.strip_prefix(".").unwrap_or(path)
}

/// Applies `work` to each item on several threads. The results have the order
/// of the items.
pub(crate) fn in_parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let threads = threads.min(MAX_THREADS).min(items.len());
    if threads <= 1 {
        return items.iter().map(work).collect();
    }
    let next = AtomicUsize::new(0);
    let mut results = thread::scope(|scope| {
        let worker = || {
            let mut done = Vec::new();
            loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(item) = items.get(index) else {
                    return done;
                };
                done.push((index, work(item)));
            }
        };
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(worker)).collect();
        let results = workers.into_iter().flat_map(|one| match one.join() {
            Ok(done) => done,
            Err(panic) => std::panic::resume_unwind(panic),
        });
        results.collect::<Vec<_>>()
    });
    results.sort_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_results_keep_the_order_of_the_items() {
        for count in [0, 1, 8, 9, 1000] {
            let items: Vec<usize> = (0..count).collect();
            let doubled: Vec<usize> = items.iter().map(|n| n * 2).collect();
            assert_eq!(in_parallel(&items, |n| n * 2), doubled);
        }
    }
}
