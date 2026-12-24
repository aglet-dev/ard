//! Chooses the directories whose files are listed.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashSet};
use std::path::Path;

use super::tree::{Directory, File, Tree};
use crate::reader::{on_one_line, plural};

/// If the names of all files take up to this part of the budget, all of them
/// are listed.
const MOST_FOR_ALL: (usize, usize) = (3, 4);
/// Otherwise they get this part, so that enough is left for what they define.
const MOST_FOR_SOME: (usize, usize) = (3, 5);
/// One directory then gets up to the part of that with this divisor.
const LARGEST_PART: usize = 6;
/// Room for the number of lines behind a name.
const LINES_ROOM: usize = " 1234567".len();
/// Of more files of one type that are not code, only the number is given.
const MAX_ALIKE: usize = 6;

/// One line of the overview.
#[derive(Debug)]
pub enum Item<'a> {
    /// A file that can have an outline.
    Source(&'a File),
    /// The other files of a directory.
    Others(Others<'a>),
    /// A directory whose files are not listed.
    Closed(&'a Directory),
}

#[derive(Debug, Default)]
pub struct Others<'a> {
    pub files: Vec<&'a File>,
    /// Extensions that too many files have, and how many.
    pub groups: Vec<(&'a str, usize)>,
}

#[derive(Debug)]
pub struct Entry<'a> {
    /// Where the files are, or the closed directory.
    pub directory: &'a Directory,
    pub item: Item<'a>,
}

#[derive(Debug)]
pub struct Plan<'a> {
    pub entries: Vec<Entry<'a>>,
}

/// A directory that could be listed next. The greatest one is.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Candidate<'a> {
    is_primary: bool,
    has_sources: bool,
    depth: Reverse<usize>,
    sources: usize,
    path: Reverse<&'a Path>,
    index: usize,
}

impl<'a> Plan<'a> {
    pub fn new(tree: &'a Tree, budget: usize) -> Self {
        let part = |(count, of): (usize, usize)| budget / of * count;
        let root = &tree.root;
        let mut open = HashSet::new();
        if cost_of_all(root, part(MOST_FOR_ALL)).is_some() {
            open_all(root, &mut open);
        } else {
            open = choose(root, part(MOST_FOR_SOME));
        }
        let mut entries = Vec::new();
        push_entries(root, &open, &mut entries);
        if cost_of_listing(root) > budget {
            // The directories should not be behind pages of files.
            entries.sort_by_key(|entry| !matches!(entry.item, Item::Closed(_)));
        }
        Self { entries }
    }

    /// Whether every file is mentioned by itself.
    pub fn lists_all(&self) -> bool {
        self.entries.iter().all(|entry| match &entry.item {
            Item::Source(_) => true,
            Item::Others(others) => others.groups.is_empty(),
            Item::Closed(_) => false,
        })
    }

    /// The entries after the first `skip` that fit into the budget, at least
    /// one, and what they cost at most.
    pub fn page(&self, skip: usize, budget: usize) -> (&[Entry<'a>], usize) {
        let rest = &self.entries[skip.min(self.entries.len())..];
        let mut used = 0;
        let mut count = 0;
        let mut last = None;
        for entry in rest {
            let mut cost = entry.item.cost();
            let has_heading = !matches!(entry.item, Item::Closed(_));
            if has_heading && last != Some(&entry.directory.path) {
                cost += cost_of_heading(entry.directory);
                last = Some(&entry.directory.path);
            }
            if count > 0 && used + cost > budget {
                break;
            }
            used += cost;
            count += 1;
        }
        (&rest[..count], used)
    }
}

fn open_all<'a>(directory: &'a Directory, open: &mut HashSet<&'a Path>) {
    open.insert(&directory.path);
    for below in &directory.directories {
        open_all(below, open);
    }
}

/// Opens directories from the outside in, those with more source files first,
/// as far as there is room. Those that take much of it have to wait, since what
/// is looked for can be in any of them.
fn choose(root: &Directory, room: usize) -> HashSet<&Path> {
    let mut largest = room / LARGEST_PART;
    let mut later = Vec::new();
    let mut open = HashSet::new();
    let mut known = vec![root];
    let mut used = cost_of_listing(root);
    let mut waiting = BinaryHeap::new();
    let mut next = Some((0, 0));
    while let Some((index, depth)) = next {
        let directory = known[index];
        open.insert(directory.path.as_path());
        for below in &directory.directories {
            waiting.push(Candidate {
                is_primary: !below.is_secondary,
                has_sources: below.sources > 0,
                depth: Reverse(depth + 1),
                sources: below.sources,
                path: Reverse(&below.path),
                index: known.len(),
            });
            known.push(below);
        }
        next = None;
        loop {
            let Some(candidate) = waiting.pop() else {
                // Now the large ones can have what is left.
                waiting.extend(later.drain(..));
                largest = room;
                if waiting.is_empty() {
                    break;
                }
                continue;
            };
            let directory = known[candidate.index];
            let listing = cost_of_listing(directory);
            let cost = used + listing - Item::Closed(directory).cost();
            if cost > room {
                continue;
            }
            if listing > largest {
                later.push(candidate);
            } else {
                used = cost;
                next = Some((candidate.index, candidate.depth.0));
                break;
            }
        }
    }
    open
}

fn push_entries<'a>(directory: &'a Directory, open: &HashSet<&Path>, entries: &mut Vec<Entry<'a>>) {
    entries.extend(items_of(directory).map(|item| Entry { directory, item }));
    for below in &directory.directories {
        if open.contains(below.path.as_path()) {
            push_entries(below, open, entries);
        } else {
            let item = Item::Closed(below);
            entries.push(Entry {
                directory: below,
                item,
            });
        }
    }
}

/// The files of a directory itself.
fn items_of(directory: &Directory) -> impl Iterator<Item = Item<'_>> {
    let mut alike: BTreeMap<&str, Vec<&File>> = BTreeMap::new();
    for file in directory.files.iter().filter(|file| !file.is_code()) {
        alike.entry(file.extension()).or_default().push(file);
    }
    let mut others = Others::default();
    // Documents that get a line of their own, too.
    let mut documents = Vec::new();
    for (extension, files) in alike {
        if files.len() > MAX_ALIKE {
            others.groups.push((extension, files.len()));
        } else if files.iter().all(|file| file.language.is_some()) {
            documents.extend(files.iter().map(|file| &file.path));
        } else {
            others.files.extend(files);
        }
    }
    let has_line = move |file: &&File| file.is_code() || documents.contains(&&file.path);
    let sources = directory.files.iter().filter(has_line);
    others.files.sort_by_key(|file| &file.path);
    let has_others = !others.files.is_empty() || !others.groups.is_empty();
    let others = has_others.then_some(Item::Others(others));
    sources.map(Item::Source).chain(others)
}

impl Item<'_> {
    /// The most characters that its line takes, without names of symbols.
    fn cost(&self) -> usize {
        let file = |file: &File| name_of(file).chars().count() + LINES_ROOM;
        1 + match self {
            Self::Source(source) => file(source),
            Self::Others(others) => {
                let files = others.files.iter().map(|other| {
                    let link = other.link.as_ref();
                    file(other) + link.map_or(0, |link| 4 + link.as_os_str().len())
                });
                let groups = others.groups.iter();
                let groups = groups.map(|(extension, _)| extension.len() + LINES_ROOM + 6);
                let parts = others.files.len() + others.groups.len();
                OTHERS.len() + files.chain(groups).sum::<usize>() + 2 * parts
            }
            Self::Closed(directory) => closed_line(directory).chars().count(),
        }
    }
}

/// Starts the line with the files that have no outline.
pub const OTHERS: &str = "others: ";

pub fn name_of(file: &File) -> String {
    let name = file.path.file_name().unwrap_or(file.path.as_os_str());
    on_one_line(&name.to_string_lossy())
}

/// Stands above the files of a directory.
pub fn heading(directory: &Directory) -> String {
    format!("{}:", directory_name(directory))
}

/// Paths are written with `/`, as everywhere in the output on Unix. On
/// Windows, `\` stays as it is in other paths.
fn directory_name(directory: &Directory) -> String {
    let path = on_one_line(&directory.path.to_string_lossy());
    path + std::path::MAIN_SEPARATOR_STR
}

/// Says how much is in a directory whose files are not listed.
pub fn closed_line(directory: &Directory) -> String {
    let name = directory_name(directory);
    let total = directory.total;
    let types = directory.main_types();
    if let [(extension, count)] = types[..]
        && count == total
    {
        return format!("{name} {}", plural(total, &format!("{extension} file")));
    }
    let types: Vec<String> = types
        .iter()
        .map(|(extension, count)| format!("{count} {extension}"))
        .collect();
    let types = match &types[..] {
        [] => String::new(),
        types => format!(" ({})", types.join(", ")),
    };
    format!("{name} {}{types}", plural(total, "file"))
}

fn cost_of_heading(directory: &Directory) -> usize {
    heading(directory).chars().count() + 1
}

/// With all directories in it closed.
fn cost_of_listing(directory: &Directory) -> usize {
    let mut files = items_of(directory).map(|item| item.cost()).peekable();
    let heading = if files.peek().is_some() {
        cost_of_heading(directory)
    } else {
        0
    };
    let below = directory.directories.iter();
    let below = below.map(|below| Item::Closed(below).cost());
    heading + files.chain(below).sum::<usize>()
}

/// `None` if it is more than `limit`.
fn cost_of_all(directory: &Directory, limit: usize) -> Option<usize> {
    if directory.total > limit {
        return None;
    }
    let files: usize = items_of(directory).map(|item| item.cost()).sum();
    let heading = cost_of_heading(directory).min(files);
    let mut cost = files + heading;
    for below in &directory.directories {
        cost += cost_of_all(below, limit)?;
    }
    (cost <= limit).then_some(cost)
}
