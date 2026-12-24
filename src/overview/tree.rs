//! The files of a directory, by directory.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::files::{Filter, shown_path, walk};
use crate::language::Language;

/// Words in the names of directories that are rarely where something is
/// defined. These are listed after the others, as far as there is room.
const SECONDARY: [&str; 19] = [
    "bench",
    "benches",
    "benchmarks",
    "doc",
    "docs",
    "e2e",
    "example",
    "examples",
    "fixtures",
    "locale",
    "locales",
    "playground",
    "samples",
    "spec",
    "test",
    "testdata",
    "tests",
    "third",
    "vendor",
];

/// Looks at whole words, as in `js_tests` or `integration-tests`.
fn is_secondary(name: &str) -> bool {
    let mut words = name.split(|c: char| !c.is_alphanumeric());
    name == "node_modules" || words.any(|word| SECONDARY.contains(&word))
}

#[derive(Debug)]
pub struct Tree {
    pub root: Directory,
    /// What could not be listed, with the reason.
    pub unreadable: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Directory {
    pub path: PathBuf,
    pub files: Vec<File>,
    pub directories: Vec<Self>,
    /// Files in it and below.
    pub total: usize,
    /// Those of them that are code with an outline.
    pub sources: usize,
    /// The same by extension, and whether they are such code.
    types: BTreeMap<String, (usize, bool)>,
    pub is_secondary: bool,
}

#[derive(Debug)]
pub struct File {
    pub path: PathBuf,
    /// Where a symbolic link leads.
    pub link: Option<PathBuf>,
    /// If `ard outline` knows it.
    pub language: Option<Language>,
}

impl File {
    pub fn is_code(&self) -> bool {
        self.language.is_some_and(Language::is_code)
    }

    pub fn extension(&self) -> &str {
        let extension = self.path.extension();
        extension.and_then(|name| name.to_str()).unwrap_or_default()
    }
}

impl Tree {
    pub fn read(root: &Path, filter: Filter) -> Self {
        let mut unreadable = Vec::new();
        let mut walk = walk(root, filter);
        walk.sort_by_file_name(|a, b| a.cmp(b));
        let start = Directory {
            path: shown_path(root).to_path_buf(),
            ..Directory::default()
        };
        // The directories around the entry that comes next.
        let mut open = vec![start];
        for entry in walk.build() {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    unreadable.push(error.to_string());
                    continue;
                }
            };
            if entry.depth() == 0 {
                continue;
            }
            while open.len() > entry.depth() {
                close_last(&mut open);
            }
            let path = shown_path(entry.path());
            let Some(kind) = entry.file_type() else {
                continue;
            };
            let parent = open.last_mut().expect("the root stays open");
            if kind.is_dir() {
                let name = entry.file_name().to_str().unwrap_or_default();
                let is_secondary = parent.is_secondary || is_secondary(name);
                open.push(Directory {
                    path: path.to_path_buf(),
                    is_secondary,
                    ..Directory::default()
                });
            } else if kind.is_file() || kind.is_symlink() {
                let link = kind.is_symlink().then(|| entry.path().read_link().ok());
                parent.files.push(File {
                    path: path.to_path_buf(),
                    language: Language::with_symbols(path).ok().filter(|_| kind.is_file()),
                    link: link.flatten(),
                });
            }
        }
        while open.len() > 1 {
            close_last(&mut open);
        }
        let mut root = open.remove(0);
        root.count();
        Self { root, unreadable }
    }
}

/// Puts a finished directory into the one around it.
fn close_last(open: &mut Vec<Directory>) {
    let Some(mut done) = open.pop() else {
        return;
    };
    done.count();
    if done.total > 0
        && let Some(parent) = open.last_mut()
    {
        parent.directories.push(done);
    }
}

impl Directory {
    /// Sums up; what is below has been counted.
    fn count(&mut self) {
        let own = self.files.iter();
        let own = own.map(|file| (file.extension(), (1, file.is_code())));
        let below = self.directories.iter().flat_map(|below| {
            let types = below.types.iter();
            types.map(|(extension, counted)| (extension.as_str(), *counted))
        });
        for (extension, (count, is_source)) in own.chain(below) {
            self.total += count;
            self.sources += if is_source { count } else { 0 };
            match self.types.get_mut(extension) {
                Some(counted) => counted.0 += count,
                None => {
                    self.types.insert(extension.to_owned(), (count, is_source));
                }
            }
        }
    }

    /// The most frequent extensions with the number of their files. Source files
    /// are mentioned even if they are few.
    pub fn main_types(&self) -> Vec<(&str, usize)> {
        const MOST: usize = 3;
        const MOST_SOURCES: usize = 2;
        let types = self.types.iter();
        let types = types.filter(|(extension, _)| !extension.is_empty());
        let mut types: Vec<(&str, usize, bool)> = types
            .map(|(extension, (count, is_source))| (extension.as_str(), *count, *is_source))
            .collect();
        types.sort_by_key(|(_, count, _)| Reverse(*count));
        let sources = types.iter().filter(|(_, _, is_source)| *is_source);
        let mut main: Vec<(&str, usize, bool)> = sources.take(MOST_SOURCES).copied().collect();
        let others = types.iter().filter(|(_, count, is_source)| {
            // Few files of a type say little about the directory.
            !is_source && count * 10 >= self.total
        });
        main.extend(others.take(MOST - main.len()));
        main.sort_by_key(|(_, count, _)| Reverse(*count));
        main.into_iter()
            .map(|(extension, count, _)| (extension, count))
            .collect()
    }
}
