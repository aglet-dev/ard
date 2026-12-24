//! Tells which files can define a name without parsing them: those that hold
//! its words.

use std::collections::HashSet;

use regex::bytes::Regex;

use crate::encoding;
use crate::language::Language;
use crate::similar::Wanted;

/// What `ard outline` calls a Kotlin companion object that has no name.
const UNWRITTEN: &str = "Companion";

/// The words of a name, such as `Reader` and `open` of `Reader::open`.
#[derive(Debug, Clone)]
pub struct Words {
    words: Vec<Regex>,
    is_ascii: bool,
}

impl Words {
    pub fn of(name: &str) -> Self {
        let words = name.split(|c: char| !is_word_char(c));
        let words = words.filter(|word| !word.is_empty() && *word != UNWRITTEN);
        let finder = |word| Regex::new(&regex::escape(word)).expect("plain text is a pattern");
        Self {
            words: words.map(finder).collect(),
            is_ascii: name.is_ascii(),
        }
    }

    /// `is_use` tells from the bytes around the last word that nothing is defined
    /// there, which spares parsing files that merely use a common name.
    fn are_in(&self, bytes: &[u8], is_use: IsUse) -> bool {
        let last = self.words.len().saturating_sub(1);
        self.words.iter().enumerate().all(|(index, word)| {
            let is_apart = |found: regex::bytes::Match| {
                let before = bytes[..found.start()].last();
                let after = bytes.get(found.end());
                let is_part = |byte: Option<&u8>| {
                    byte.is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
                };
                let is_use = index == last && is_use(before, after);
                !is_part(before) && !is_part(after) && !is_use
            };
            word.find_iter(bytes).any(is_apart)
        })
    }
}

pub fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Takes the bytes before and after a word.
type IsUse = fn(Option<&u8>, Option<&u8>) -> bool;

/// Where the word is no definition. `a.name` never is one in most languages,
/// but in Kotlin there is `fun String.name()`, in JavaScript `exports.name =`.
fn is_use(language: Language) -> Option<IsUse> {
    match language {
        // In `Reader{Name: "a"}`, too.
        Language::Go => Some(|before, after| before == Some(&b'.') || after == Some(&b':')),
        Language::Rust | Language::Python | Language::C | Language::Cpp | Language::Java => {
            Some(|before, _| before == Some(&b'.'))
        }
        _ => None,
    }
}

/// What a file holds of the names.
pub struct Held {
    /// For each name, whether all of its words are there.
    pub names: Vec<bool>,
    /// The same if they could be a definition.
    pub definitions: Vec<bool>,
    /// Only if there may be a definition.
    pub text: Option<String>,
}

/// `None` if the file holds none of the names, or is binary.
pub fn search(names: &[Words], bytes: &[u8], language: Language) -> Option<Held> {
    let encoding = encoding::sniff_bytes(bytes)?;
    let find = |bytes: &[u8], is_use: IsUse| -> Vec<bool> {
        let held = names.iter().map(|words| words.are_in(bytes, is_use));
        held.collect()
    };
    // In UTF-16 every word looks different, and in older encodings those that
    // are not ASCII.
    let is_readable = encoding.is_utf8()
        && (names.iter().all(|words| words.is_ascii) || std::str::from_utf8(bytes).is_ok());
    if is_readable && !find(bytes, |_, _| false).contains(&true) {
        return None;
    }
    let decode = || Some(encoding::decode_bytes(bytes)?.0);
    let decoded = if is_readable { None } else { Some(decode()?) };
    let readable = decoded.as_ref().map_or(bytes, |text| text.as_bytes());
    let held = find(readable, |_, _| false);
    let definitions = match is_use(language) {
        Some(is_use) => find(readable, is_use),
        None => held.clone(),
    };
    if !held.contains(&true) {
        return None;
    }
    let text = if definitions.contains(&true) {
        decoded.or_else(decode)
    } else {
        None
    };
    Some(Held {
        names: held,
        definitions,
        text,
    })
}

/// The words of a text that are similar to a name, with their ranks.
pub fn similar<'a>(wanted: &Wanted, text: &'a str) -> Vec<(&'a str, usize)> {
    let mut seen = HashSet::new();
    let is_apart = |byte: &u8| byte.is_ascii() && !byte.is_ascii_alphanumeric() && *byte != b'_';
    let words = text.as_bytes().split(is_apart);
    let words = words.filter_map(|word| std::str::from_utf8(word).ok());
    let words = words.filter(|word| wanted.may_be_like(word) && seen.insert(*word));
    words
        .filter_map(|word| Some((word, wanted.rank(word)?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::syntax::{self, Kind};

    /// Names of symbols in a file that `search` would overlook.
    fn overlooked(path: &Path) -> Vec<String> {
        let Ok(outline) = syntax::parse(path) else {
            return Vec::new();
        };
        let bytes = std::fs::read(path).unwrap();
        let named = outline.symbols.iter();
        let named = named.filter(|symbol| symbol.kind != Kind::Block);
        let names: Vec<&str> = named.map(|symbol| symbol.name.as_str()).collect();
        let words: Vec<Words> = names.iter().map(|name| Words::of(name)).collect();
        if words.is_empty() {
            return Vec::new();
        }
        let held = search(&words, &bytes, Language::of(path).unwrap());
        let definitions = held.map_or(vec![false; names.len()], |held| held.definitions);
        let names = names.into_iter().zip(definitions);
        names
            .filter(|(_, is_held)| !is_held)
            .map(|(name, _)| name.to_owned())
            .collect()
    }

    #[test]
    fn no_symbol_of_the_samples_is_overlooked() {
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/samples");
        let files = std::fs::read_dir(samples).unwrap();
        let files: Vec<PathBuf> = files.map(|file| file.unwrap().path()).collect();
        assert!(files.len() > 20);
        for path in files {
            assert_eq!(overlooked(&path), Vec::<String>::new(), "{path:?}");
        }
    }
}
