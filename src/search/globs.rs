//! Limits a search to some files, with the globs of `-g` and the types of `-t`.
//!
//! The types are those of ripgrep, and a file has to pass both. Globs have the syntax of `.gitignore`, as in ripgrep, and the last one that
//! matches a file decides. Two things are different here. A glob only narrows
//! a search: it never brings back what ignore rules leave out, or a hidden
//! file. And one with a `/` holds from the path that is searched as well as
//! from the current directory, since either may be meant.

use std::borrow::Cow;
use std::env;
use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::types::{Types, TypesBuilder};

use crate::model::{Error, ErrorCode};
use crate::reader::on_one_line;

/// Globs in the order given. Without any, every file is searched.
#[derive(Debug, Clone, Default)]
pub struct Globs {
    /// As they were given, to repeat them in a command.
    texts: Vec<String>,
    rules: Arc<[Rule]>,
    /// Names of types, and whether files of that type are left out.
    type_names: Vec<(bool, String)>,
    types: Option<Types>,
}

#[derive(Debug)]
struct Rule {
    /// Whether the glob starts with `!`.
    excludes: bool,
    glob: Gitignore,
    /// Finds the files in a directory that the glob names. Git's rules hold for
    /// a directory by not entering it, which only works to leave it out.
    inside: Option<Gitignore>,
}

impl Globs {
    pub fn new(texts: Vec<String>) -> Result<Self, Error> {
        let rules: Result<_, _> = texts.iter().map(|text| Rule::new(text)).collect();
        Ok(Self {
            rules: rules?,
            texts,
            ..Self::default()
        })
    }

    /// Takes only files of one of the types `only`, and none of the types `not`.
    pub fn with_types(self, only: &[String], not: &[String]) -> Result<Self, Error> {
        if only.is_empty() && not.is_empty() {
            return Ok(self);
        }
        let mut builder = TypesBuilder::new();
        builder.add_defaults();
        for name in only {
            builder.select(name);
        }
        for name in not {
            builder.negate(name);
        }
        let types = builder.build().map_err(|error| {
            let message = match error {
                ignore::Error::UnrecognizedFileType(name) => format!(
                    "unknown file type '{0}'; types have the names that ripgrep uses, such as \
                     rust, py or ts; for the ending of a name, use -g '*.{0}'",
                    on_one_line(&name)
                ),
                other => other.to_string(),
            };
            Error::new(ErrorCode::Usage, message)
        })?;
        let only = only.iter().map(|name| (false, name.clone()));
        let not = not.iter().map(|name| (true, name.clone()));
        Ok(Self {
            type_names: only.chain(not).collect(),
            types: Some(types),
            ..self
        })
    }

    /// The same with one more glob.
    pub(super) fn and(&self, glob: &str) -> Result<Self, Error> {
        let texts = self.texts.iter().cloned().chain([glob.to_owned()]);
        Ok(Self {
            type_names: self.type_names.clone(),
            types: self.types.clone(),
            ..Self::new(texts.collect())?
        })
    }

    pub fn is_empty(&self) -> bool {
        self.texts.is_empty() && self.types.is_none()
    }

    /// The options that select files here, for messages.
    pub(super) fn options(&self) -> String {
        let has_type = |excludes: bool| self.type_names.iter().any(|one| one.0 == excludes);
        let used = [
            ("-g", !self.texts.is_empty()),
            ("-t", has_type(false)),
            ("-T", has_type(true)),
        ];
        let used = used.into_iter().filter(|(_, is_used)| *is_used);
        let used: Vec<&str> = used.map(|(name, _)| name).collect();
        used.join(" and ")
    }

    pub(super) fn type_args(&self) -> impl Iterator<Item = OsString> {
        let names = self.type_names.iter();
        names.flat_map(|(excludes, name)| {
            let option = if *excludes { "-T" } else { "-t" };
            [option.into(), name.into()]
        })
    }

    /// Whether a file or directory that is named by itself would pass, going by
    /// its name.
    pub fn admits_name(&self, path: &Path) -> bool {
        let name = path.file_name().map_or(path, Path::new);
        self.is_empty() || self.admits(&[name], path.is_dir())
    }

    pub fn texts(&self) -> &[String] {
        &self.texts
    }

    /// Whether to search a file, or to enter a directory. `views` is its path
    /// as seen from different places.
    fn admits(&self, views: &[&Path], is_dir: bool) -> bool {
        let has_type = |types: &Types| !types.matched(views[0], is_dir).is_ignore();
        if !is_dir && !self.types.as_ref().is_none_or(has_type) {
            return false;
        }
        let decides = |rule: &&Rule| views.iter().any(|path| rule.matches(path, is_dir));
        match self.rules.iter().rev().find(decides) {
            Some(rule) => !rule.excludes,
            // What a directory is called says nothing about the files in it.
            None => is_dir || self.rules.iter().all(|rule| rule.excludes),
        }
    }

    /// Whether to search a file below `root`, or to enter a directory there.
    pub(super) fn filter(&self, root: &Path) -> impl Fn(&Path, bool) -> bool + use<> {
        let globs = self.clone();
        let root = root.to_owned();
        let current = env::current_dir().unwrap_or_default();
        move |path, is_dir| {
            if globs.is_empty() {
                return true;
            }
            let from_root = path.strip_prefix(&root).unwrap_or(path);
            let from_current = path.strip_prefix(&current).unwrap_or(path);
            globs.admits(&[from_root, from_current], is_dir)
        }
    }
}

impl Rule {
    fn new(text: &str) -> Result<Self, Error> {
        let invalid = |reason: &str| {
            let message = format!("invalid glob '{}': {reason}", on_one_line(text));
            Error::new(ErrorCode::Usage, message)
        };
        let glob = text.strip_prefix('!');
        let excludes = glob.is_some();
        let glob = with_slashes(glob.unwrap_or(text));
        // `.gitignore` has no `./`, but paths are often written that way.
        let glob = match glob.strip_prefix("./") {
            Some(rest) => Cow::Owned(format!("/{rest}")),
            None => glob,
        };
        let name = glob.trim_end_matches('/');
        if name.trim().is_empty() {
            return Err(invalid("it is empty"));
        }
        let build = |glob: &str| {
            let mut builder = GitignoreBuilder::new("");
            // Only in a file do these have a meaning.
            let escape = if glob.starts_with(['!', '#']) {
                r"\"
            } else {
                ""
            };
            let added = builder.add_line(None, &format!("{escape}{glob}"));
            added.map_err(|error| match error {
                ignore::Error::Glob { err, .. } => invalid(&err),
                other => invalid(&other.to_string()),
            })?;
            builder.build().map_err(|error| invalid(&error.to_string()))
        };
        // `src/*` stands for the files right in there, as in a shell.
        let names_directory = glob.ends_with('/') || !name.contains(['*', '?', '[', '{']);
        let inside = if names_directory && !excludes {
            let start = if name.contains('/') { "" } else { "**/" };
            Some(build(&format!("{start}{name}/**"))?)
        } else {
            None
        };
        Ok(Self {
            excludes,
            glob: build(&glob)?,
            inside,
        })
    }

    fn matches(&self, path: &Path, is_dir: bool) -> bool {
        let matches = |glob: &Gitignore| glob.matched(path, is_dir).is_ignore();
        matches(&self.glob) || (!is_dir && self.inside.as_ref().is_some_and(matches))
    }
}

/// On Windows, `\` separates the parts of a path. There it still escapes the
/// characters of a glob that a file name can have.
fn with_slashes(glob: &str) -> Cow<'_, str> {
    if !cfg!(windows) || !glob.contains('\\') {
        return Cow::Borrowed(glob);
    }
    let mut chars = glob.chars().peekable();
    let mut text = String::new();
    while let Some(c) = chars.next() {
        let escapes = chars.peek().is_some_and(|next| "[]{}!#".contains(*next));
        text.push(if c == '\\' && !escapes { '/' } else { c });
    }
    Cow::Owned(text)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    /// Those of `files` that are searched in the directory `root`, by the rule
    /// that a directory is not entered if it is left out.
    fn searched(root: &str, globs: &[&str]) -> Vec<&'static str> {
        let files = [
            "a.rs",
            "b.py",
            "lib/c.rs",
            "src/d.rs",
            "src/lib/e.rs",
            "src/lib/f.py",
            "src/[x]/#g",
        ];
        let globs = globs.iter().map(|glob| (*glob).to_owned()).collect();
        let filter = Globs::new(globs).unwrap().filter(Path::new(root));
        let is_searched = |file: &&str| {
            let path = Path::new(*file);
            let Ok(below) = path.strip_prefix(root) else {
                return false;
            };
            let mut directories: Vec<PathBuf> = below
                .ancestors()
                .skip(1)
                .filter(|directory| !directory.as_os_str().is_empty())
                .map(|directory| Path::new(root).join(directory))
                .collect();
            directories.reverse();
            directories.iter().all(|directory| filter(directory, true)) && filter(path, false)
        };
        files.into_iter().filter(is_searched).collect()
    }

    #[test]
    fn a_glob_without_a_slash_holds_on_every_level() {
        assert_eq!(searched("", &["*.py"]), ["b.py", "src/lib/f.py"]);
        assert_eq!(searched("", &["{a,c}.*"]), ["a.rs", "lib/c.rs"]);
        assert_eq!(searched("", &["#g"]), ["src/[x]/#g"]);
        assert_eq!(searched("", &[]).len(), 7);
    }

    #[test]
    fn a_glob_with_a_slash_holds_from_the_current_directory_and_the_root() {
        for glob in ["src/*.rs", "/src/*.rs", "./src/*.rs"] {
            assert_eq!(searched("", &[glob]), ["src/d.rs"], "{glob}");
            assert_eq!(searched("src", &[glob]), ["src/d.rs"], "{glob}");
        }
        assert_eq!(searched("", &["lib/*.rs"]), ["lib/c.rs"]);
        assert_eq!(searched("src", &["lib/*.rs"]), ["src/lib/e.rs"]);
        assert_eq!(searched("", &["src/**/*.rs"]), ["src/d.rs", "src/lib/e.rs"]);
        assert_eq!(searched("", &["src/*"]), ["src/d.rs"]);
    }

    #[test]
    fn a_directory_stands_for_the_files_in_it() {
        for glob in ["lib", "lib/", "**/lib/"] {
            let files = ["lib/c.rs", "src/lib/e.rs", "src/lib/f.py"];
            assert_eq!(searched("", &[glob]), files, "{glob}");
        }
        let files = ["src/lib/e.rs", "src/lib/f.py"];
        for glob in ["src/lib", "./src/lib/"] {
            assert_eq!(searched("", &[glob]), files, "{glob}");
        }
        assert_eq!(searched("", &["/lib"]), ["lib/c.rs"]);
        assert_eq!(searched("src", &["lib"]), files);
    }

    #[test]
    fn an_exclamation_mark_leaves_files_out_and_the_last_glob_decides() {
        let rest = ["a.rs", "b.py", "src/d.rs", "src/[x]/#g"];
        assert_eq!(searched("", &["!lib"]), rest);
        assert_eq!(searched("", &["!lib/"]), rest);
        assert_eq!(searched("", &["*.rs", "!lib"]), ["a.rs", "src/d.rs"]);
        assert_eq!(searched("", &["!*.rs", "a.rs"]), ["a.rs"]);
        assert_eq!(searched("", &["a.rs", "!*.rs"]), [""; 0]);
        // What is named as the path to search is searched.
        assert_eq!(searched("src", &["!src"]).len(), 4);
    }

    #[test]
    fn an_invalid_glob_is_an_error() {
        for glob in ["", " ", "!", "/", "./", "a{b", "[z-a]"] {
            let error = Globs::new(vec![glob.to_owned()]).unwrap_err();
            let start = format!("invalid glob '{glob}': ");
            assert!(error.message.starts_with(&start), "{error}");
            assert!(!error.message.contains('\n'), "{error}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn backslashes_separate_directories_on_windows() {
        assert_eq!(searched("", &[r"src\*.rs"]), ["src/d.rs"]);
        assert_eq!(searched("", &[r"!src\lib"]).len(), 5);
        // A bracket of a name is still escaped.
        assert_eq!(searched("", &[r"src\\[x\]\*"]), ["src/[x]/#g"]);
        assert_eq!(searched("", &[r"src/\[x\]/*"]), ["src/[x]/#g"]);
    }
}
