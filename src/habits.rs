//! Options that people and agents know from grep, ripgrep, git, head and tail.
//!
//! What `ard` can do is turned into its own options before they are parsed.
//! What is the case anyway is dropped. For everything else there is an error
//! that says why, with the command that works without it: an option must never
//! be ignored if the output would mean something else.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::Path;

use ard::model::{Error, ErrorCode};
use ard::reader::on_one_line;
use ard::resume::command_line;
use ard::search::{Globs, grep_syntax};
use clap::Command;

/// What to do about an option that is not one of `ard`.
#[derive(Clone, Copy)]
enum Do {
    /// Output is like that anyway, or the option is about speed or looks.
    Drop,
    /// The same as another option without a value.
    Flag(&'static str),
    /// The same as another option with the same value.
    Value(&'static str),
    /// Has a value, and needs a closer look.
    Convert(fn(&str) -> Converted),
    /// Has a value that does not matter.
    DropValue,
    Refuse(&'static str),
    RefuseValue(&'static str),
}

enum Converted {
    /// Arguments to go on with.
    To(Vec<String>),
    /// Globs that leave out files. They hold whichever `-g` comes after them.
    Last(Vec<String>),
    /// Globs that select files. They come before those that leave out some.
    First(Vec<String>),
    Refused(&'static str),
}

use Converted::{First, Last, Refused, To};
use Do::{Convert, Drop, DropValue, Flag, Refuse, RefuseValue, Value};

type Table = &'static [(&'static [&'static str], Do)];

const BINARY: &str = "binary files are not searched";
const PLACES: &str = "lines have their number, and --json also gives the column of each match, as \
                      'match_col'";
const ONE_LINE: &str = "the pattern is matched against one line at a time; -A N shows what comes \
                        after a match";
const IGNORE: &str = "ignore rules are turned off together, with --no-ignore";
const GLOBS: &str = "files are chosen with -g GLOB and -t TYPE";
const ENDS: &str = "names are printed one per line";

const SEARCH: Table = &[
    // The way it is.
    (&["-n", "--line-number"], Drop),
    (&["-H", "--with-filename", "-h", "--no-filename"], Drop),
    (&["-E", "--extended-regexp", "-P", "--perl-regexp"], Drop),
    (&["--pcre2", "--auto-hybrid-regex", "--no-pcre2"], Drop),
    (&["-I", "--no-binary", "--crlf", "--no-follow"], Drop),
    // In grep, not to mention unreadable files; in ripgrep, to respect case.
    (&["-s", "--no-messages", "--no-ignore-messages"], Drop),
    (&["--case-sensitive", "--no-ignore-case"], Drop),
    (&["--no-color", "--pretty"], Drop),
    (&["--heading", "--no-heading", "--break", "--stats"], Drop),
    (
        &["--line-buffered", "--no-line-buffered", "--block-buffered"],
        Drop,
    ),
    (
        &["--mmap", "--no-mmap", "--no-config", "--sort-files"],
        Drop,
    ),
    (
        &["--max-columns-preview", "--initial-tab", "--untracked"],
        Drop,
    ),
    (
        &["-j", "--threads", "--hyperlink-format", "--colors"],
        DropValue,
    ),
    // By another name.
    (&["-y"], Flag("-i")),
    (&["-R", "--dereference-recursive"], Flag("--follow")),
    (&["-."], Flag("--hidden")),
    (&["-M", "--max-columns"], Value("--max-line-len")),
    (&["--silent"], Flag("-q")),
    (
        &["--include"],
        Convert(|glob| First(vec!["-g".into(), glob.into()])),
    ),
    (
        &["--exclude"],
        Convert(|glob| Last(vec!["-g".into(), format!("!{glob}")])),
    ),
    (
        &["--exclude-dir"],
        Convert(|glob| {
            Last(vec![
                "-g".into(),
                format!("!{}/", glob.trim_end_matches('/')),
            ])
        }),
    ),
    (
        &["-d", "--directories"],
        Convert(|value| match value {
            "recurse" => To(Vec::new()),
            _ if value.parse::<usize>().is_ok() => To(vec!["--max-depth".into(), value.into()]),
            _ => Refused("directories are always searched"),
        }),
    ),
    (
        &["--binary-files"],
        Convert(|value| match value {
            "without-match" => To(Vec::new()),
            _ => Refused(BINARY),
        }),
    ),
    (
        &["--sort"],
        Convert(|value| match value {
            "path" | "none" => To(Vec::new()),
            _ => Refused("results are always in path order"),
        }),
    ),
    // What does not work, or would mean something else.
    (&["-a", "--text", "--binary"], Refuse(BINARY)),
    (
        &["-b", "--byte-offset", "--column", "--vimgrep"],
        Refuse(PLACES),
    ),
    (
        &["-U", "--multiline", "--multiline-dotall"],
        Refuse(ONE_LINE),
    ),
    (
        &["-z", "--null-data", "--search-zip"],
        Refuse("files are read as lines of plain text, and not unpacked"),
    ),
    (&["-Z", "-0", "--null"], Refuse(ENDS)),
    (
        &["-p", "--show-function"],
        Refuse("this means different things in git grep and ripgrep; -W shows the function"),
    ),
    (
        &["--replace"],
        RefuseValue("text is only shown as it is in the file"),
    ),
    (&["--trim"], Refuse("lines keep their indentation")),
    (
        &["--count-matches"],
        Refuse("-c counts matching lines, not every match in a line; -o shows each one"),
    ),
    (
        &["--include-zero"],
        Refuse("-L lists the files without a match"),
    ),
    (
        &["--passthru", "--passthrough"],
        Refuse("'ard read FILE' prints all lines"),
    ),
    (
        &["--no-group-separator"],
        Refuse("'--' stands where lines are left out"),
    ),
    (
        &[
            "--group-separator",
            "--context-separator",
            "--path-separator",
        ],
        RefuseValue("the output has one form"),
    ),
    (
        &["--sortr"],
        RefuseValue("results are always in path order"),
    ),
    (
        &["--encoding"],
        RefuseValue("the encoding of each file is recognized"),
    ),
    (&["--engine"], RefuseValue("there is one regex engine")),
    (
        &["--iglob"],
        RefuseValue("globs tell upper from lower case; '*.[jJ][pP][gG]' finds either"),
    ),
    (
        &["--glob-case-insensitive"],
        Refuse("globs tell upper from lower case; '*.[jJ][pP][gG]' finds either"),
    ),
    (
        &["--exclude-from", "--ignore-file", "--type-add"],
        RefuseValue(GLOBS),
    ),
    (
        &["--type-list"],
        Refuse("types have the names that ripgrep uses, such as rust, py or ts"),
    ),
    (
        &["--max-filesize"],
        RefuseValue("files of any size are searched"),
    ),
    (
        &["--no-ignore-vcs", "--no-ignore-dot", "--no-ignore-parent"],
        Refuse(IGNORE),
    ),
    (
        &[
            "--no-ignore-global",
            "--no-ignore-exclude",
            "--no-ignore-files",
        ],
        Refuse(IGNORE),
    ),
    (
        &["--cached"],
        Refuse("files are searched as they are on disk; 'ard read :FILE' reads what is staged"),
    ),
];

const READ: Table = &[
    (&["--offset", "--start-line"], Value("--start")),
    (&["--end-line"], Value("--end")),
    (
        &["--lines", "--line-range"],
        Convert(|value| {
            let range = value.split_once(['-', ':', ',']);
            match range {
                None => To(vec!["--limit".into(), value.into()]),
                Some((start, "")) => To(vec!["--start".into(), start.into()]),
                Some(("", end)) => To(vec!["--end".into(), end.into()]),
                Some((start, end)) => To(vec![
                    "--start".into(),
                    start.into(),
                    "--end".into(),
                    end.into(),
                ]),
            }
        }),
    ),
    (&["--head"], Value("--limit")),
    (&["--number", "--line-numbers", "--no-pager"], Drop),
    (&["--color"], Drop),
    (
        &["-f", "--follow"],
        Refuse("a file is read once, as it is now"),
    ),
    (
        &["-c", "--bytes"],
        RefuseValue("text is counted in lines; --max-chars N limits characters"),
    ),
    (
        &["-A", "--show-all"],
        Refuse("control characters are not made visible"),
    ),
];

const DIFF: Table = &[
    (
        &["--name-only", "--name-status", "--numstat"],
        Flag("--stat"),
    ),
    (&["--shortstat", "--dirstat", "--summary"], Flag("--stat")),
    (&["-p", "-u", "--patch", "--no-color", "--color"], Drop),
    (&["--no-pager", "--no-ext-diff", "--no-prefix"], Drop),
    (&["-M", "--find-renames"], Drop),
    (
        &["-w", "-b", "--ignore-all-space", "--ignore-space-change"],
        Refuse("changes of white space are always shown"),
    ),
    (
        &["-U", "--unified"],
        RefuseValue("the lines around a change are fixed; 'ard diff FILE NAME' shows a function"),
    ),
    (
        &["-W", "--function-context"],
        Refuse("'ard diff FILE NAME' shows the change inside one function"),
    ),
    (
        &["--word-diff", "--color-words"],
        Refuse("changes are shown by lines"),
    ),
    (
        &["--diff-filter"],
        RefuseValue("all changed files are listed; the overview marks new and deleted ones"),
    ),
];

/// No filter of `git log` can be left out: the list would hold other commits.
const COMMITS: &str =
    "commits are chosen by revision, file and function; 'git log' has this filter";
const PATCH: &str = "'ard diff COMMIT^ COMMIT' shows what a commit changed";

const LOG: Table = &[
    (
        &[
            "--oneline",
            "--decorate",
            "--no-decorate",
            "--abbrev-commit",
        ],
        Drop,
    ),
    (&["--no-color", "--color", "--no-pager", "--follow"], Drop),
    (&["--date"], DropValue),
    (&["--max-count"], Value("-n")),
    (
        &[
            "-p",
            "-u",
            "--patch",
            "--stat",
            "--name-only",
            "--name-status",
        ],
        Refuse(PATCH),
    ),
    (&["--graph"], Refuse("commits are a plain list")),
    (
        &["--format", "--pretty"],
        RefuseValue("--full adds authors and whole messages"),
    ),
    (
        &["--since", "--after", "--until", "--before", "--author"],
        RefuseValue(COMMITS),
    ),
    (
        &["--grep", "-S", "-G", "--diff-filter"],
        RefuseValue(COMMITS),
    ),
    (
        &["--all", "--no-merges", "--merges", "--first-parent"],
        Refuse(COMMITS),
    ),
    (&["--reverse"], Refuse("the newest commit comes first")),
    (
        &["-L"],
        RefuseValue(
            "'ard log FILE NAME' follows one function, and 'ard blame FILE:10-40' tells \
                     the commits of some lines",
        ),
    ),
];

const BLAME: Table = &[
    (&["--no-pager", "--show-number", "--show-name"], Drop),
    (&["--date"], DropValue),
    (
        &["-w", "-M", "-C"],
        Refuse("each line has the commit that last changed it, even if it only moved"),
    ),
    (
        &["-p", "--porcelain", "--line-porcelain"],
        Refuse("--json has all fields"),
    ),
];

const OUTLINE: Table = &[
    (&["-R", "--recursive", "-l"], Drop),
    (&["-a", "--all"], Flag("--hidden")),
    (
        &["-L", "--depth", "--max-depth", "--level"],
        RefuseValue("a large directory is shortened to fit by itself"),
    ),
];

/// The command that does what a program of this name does.
pub fn other_name(program: &str) -> Option<&'static str> {
    Some(match program {
        "grep" | "egrep" | "fgrep" | "rg" | "ag" | "ack" => "ard search",
        "cat" | "head" | "tail" | "sed" | "less" | "more" | "bat" | "view" => "ard read",
        "ls" | "tree" | "find" | "fd" => "ard outline",
        "show" => "ard diff COMMIT^ COMMIT",
        "status" => "ard diff --stat",
        _ => return None,
    })
}

fn table(command: &str) -> Table {
    match command {
        "search" => SEARCH,
        "read" => READ,
        "diff" => DIFF,
        "log" => LOG,
        "blame" => BLAME,
        "outline" => OUTLINE,
        _ => &[],
    }
}

/// The options of a command of `ard`, and whether they take a value.
#[derive(Default)]
struct Own {
    short: HashMap<char, bool>,
    long: HashMap<String, bool>,
}

impl Own {
    fn of(cli: &Command, command: &str) -> Self {
        let mut own = Self {
            short: HashMap::from([('V', false)]),
            long: HashMap::from([("help".to_owned(), false), ("version".to_owned(), false)]),
        };
        // In grep, -h means something, and that is seen to below.
        if command != "search" {
            own.short.insert('h', false);
        }
        let globals = cli.get_arguments().filter(|arg| arg.is_global_set());
        let command = cli.find_subcommand(command);
        let args = command.into_iter().flat_map(Command::get_arguments);
        for arg in args.chain(globals).filter(|arg| !arg.is_hide_set()) {
            let has_value = arg.get_action().takes_values();
            let shorts = arg.get_short_and_visible_aliases().unwrap_or_default();
            own.short.extend(shorts.into_iter().map(|c| (c, has_value)));
            let longs = arg.get_long_and_visible_aliases().unwrap_or_default();
            let longs = longs.into_iter().map(str::to_owned);
            own.long.extend(longs.map(|name| (name, has_value)));
        }
        own
    }
}

/// Turns the arguments after the name of `command` into those that it knows.
pub fn translate(cli: &Command, command: &str, args: &[OsString]) -> Result<Vec<OsString>, Error> {
    let mut translation = Translation {
        command: command.to_owned(),
        own: Own::of(cli, command),
        ..Translation::default()
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--" {
            translation.after = [arg].into_iter().chain(args).cloned().collect();
            break;
        }
        let text = arg.to_str();
        match text {
            Some(text) if text.starts_with("--") => translation.long(text, &mut args),
            Some(text) if text.len() > 1 && text.starts_with('-') => {
                translation.short(text, &mut args);
            }
            _ => {
                translation.operands += 1;
                translation.out.push(arg.clone());
            }
        }
    }
    translation.finish()
}

#[derive(Default)]
struct Translation {
    command: String,
    own: Own,
    out: Vec<OsString>,
    /// Globs that go in front, and at the end.
    first: Vec<OsString>,
    last: Vec<OsString>,
    /// `--` and what follows it.
    after: Vec<OsString>,
    operands: usize,
    /// Options that do not work, as they were written, with the reason.
    refused: Vec<(String, String)>,
    asks_for_help: bool,
    /// How often `-u` was given.
    unrestricted: usize,
    lists_files: bool,
    is_basic: bool,
    /// Directories are searched anyway, but this rules out standard input.
    is_recursive: bool,
}

type Rest<'a, 'b> = &'a mut std::slice::Iter<'b, OsString>;

impl Translation {
    fn long(&mut self, text: &str, rest: Rest) {
        let (name, value) = match text.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (text, None),
        };
        if name == "--regexp" && self.command == "search" {
            let value = value.map(OsString::from);
            self.out.push("-e".into());
            self.out.extend(value.or_else(|| rest.next().cloned()));
            return;
        }
        if let Some(has_value) = self.own.long.get(&name[2..]) {
            self.out.push(text.into());
            if *has_value && value.is_none() {
                self.out.extend(rest.next().cloned());
            }
            return;
        }
        if !self.special(name, value, rest) && !self.known(name, value, rest) {
            // The parser says that there is no such option.
            self.out.push(text.into());
        }
    }

    /// One or more options behind one dash, as in `-rnA3`.
    fn short(&mut self, text: &str, rest: Rest) {
        let mut chars = text[1..].char_indices();
        while let Some((index, option)) = chars.next() {
            let after = &text[1 + index + option.len_utf8()..];
            let name = format!("-{option}");
            if option.is_ascii_digit() {
                let digits: String = text[1 + index..]
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect();
                let count = match self.command.as_str() {
                    // `grep -3` shows context, `head -3` and `git log -3` a number.
                    "search" => "-C",
                    "read" | "log" => "-n",
                    _ => {
                        self.out.push(text.into());
                        return;
                    }
                };
                self.out.extend([count.into(), digits.as_str().into()]);
                for _ in 1..digits.len() {
                    chars.next();
                }
                continue;
            }
            if let Some(has_value) = self.own.short.get(&option) {
                if !*has_value {
                    self.out.push(name.into());
                    continue;
                }
                match (self.command.as_str(), option) {
                    ("search", 'e') if !after.is_empty() => {
                        self.out.extend(["-e".into(), after.into()]);
                    }
                    ("read", 'n') => self.count_of_read(after, rest),
                    _ => {
                        self.out.push(format!("{name}{after}").into());
                        if after.is_empty() {
                            self.out.extend(rest.next().cloned());
                        }
                    }
                }
                return;
            }
            let value = match after {
                "" => None,
                _ => Some(after.strip_prefix('=').unwrap_or(after)),
            };
            let takes_value = self.takes_value(&name);
            let is_known = if takes_value {
                self.special(&name, value, rest) || self.known(&name, value, rest)
            } else {
                self.special(&name, None, rest) || self.known(&name, None, rest)
            };
            if !is_known {
                self.out.push(format!("{name}{after}").into());
                return;
            }
            if takes_value {
                return;
            }
        }
    }

    fn find(&self, name: &str) -> Option<Do> {
        let mut rows = table(&self.command).iter();
        rows.find(|(names, _)| names.contains(&name))
            .map(|(_, what)| *what)
    }

    fn takes_value(&self, name: &str) -> bool {
        let takes = matches!(
            self.find(name),
            Some(Value(_) | Convert(_) | DropValue | RefuseValue(_))
        );
        takes
            || matches!(
                (self.command.as_str(), name),
                ("search", "-f") | ("blame", "-L")
            )
    }

    /// Options that depend on others, or that act on more than themselves.
    fn special(&mut self, name: &str, value: Option<&str>, rest: Rest) -> bool {
        let is_bare = value.is_none();
        let value = |rest: Rest| match value {
            Some(value) => value.to_owned(),
            None => rest
                .next()
                .map_or(String::new(), |next| next.to_string_lossy().into()),
        };
        match (self.command.as_str(), name) {
            ("search", "-h") => self.asks_for_help = true,
            ("search", "-u" | "--unrestricted") => {
                self.unrestricted += 1;
                match self.unrestricted {
                    1 => self.out.push("--no-ignore".into()),
                    2 => self.out.push("--hidden".into()),
                    _ => self.refuse("-uuu", BINARY),
                }
            }
            ("search", "-G" | "--basic-regexp") => self.is_basic = true,
            ("search", "-f" | "--file") => {
                let file = value(rest);
                self.refuse(
                    &format!("{name} {file}"),
                    "patterns are not read from a file; give each with -e, or use grep",
                );
            }
            ("search", "-r" | "--recursive") => self.is_recursive = true,
            ("search", "--files") => self.lists_files = true,
            ("search", "--color" | "--colour") => {
                // `--color=never` in both, but `--color never` in ripgrep only.
                let has_value = matches!(
                    rest.as_slice().first().and_then(|next| next.to_str()),
                    Some("never" | "always" | "auto" | "ansi")
                );
                if is_bare && has_value {
                    rest.next();
                }
            }
            ("blame", "-L") => {
                let lines = value(rest);
                self.blame_lines(&lines);
            }
            _ => return false,
        }
        true
    }

    fn known(&mut self, name: &str, value: Option<&str>, rest: Rest) -> bool {
        let Some(what) = self.find(name) else {
            return false;
        };
        let written = match value {
            Some(value) if name.starts_with("--") => format!("{name}={value}"),
            Some(value) => format!("{name}{value}"),
            None => name.to_owned(),
        };
        let mut value = || match value {
            Some(value) => Some(OsString::from(value)),
            None => rest.next().cloned(),
        };
        match what {
            Drop => {}
            DropValue => {
                value();
            }
            Flag(own) => self.out.push(own.into()),
            Value(own) => {
                self.out.push(own.into());
                self.out.extend(value());
            }
            Refuse(reason) => self.refuse(&written, reason),
            RefuseValue(reason) => {
                value();
                self.refuse(&written, reason);
            }
            Convert(convert) => {
                let value = value().unwrap_or_default();
                let to_args = |args: Vec<String>| args.into_iter().map(OsString::from);
                match convert(&value.to_string_lossy()) {
                    To(args) => self.out.extend(to_args(args)),
                    First(args) => self.first.extend(to_args(args)),
                    Last(args) => self.last.extend(to_args(args)),
                    Refused(reason) => self.refuse(&written, reason),
                }
            }
        }
        true
    }

    /// `-n 20` as in `head`, `-n +20` as in `tail`, and `-n FILE` as in `cat`.
    fn count_of_read(&mut self, attached: &str, rest: Rest) {
        let value = match attached {
            "" => rest.next().cloned(),
            _ => Some(attached.into()),
        };
        let text = value.as_deref().and_then(OsStr::to_str).unwrap_or("");
        if let Some(start) = text.strip_prefix('+') {
            self.out.extend(["-s".into(), start.into()]);
        } else if text.parse::<usize>().is_err() && fs::metadata(text).is_ok() {
            // Lines are numbered anyway.
            self.operands += 1;
            self.out.extend(value);
        } else {
            self.out.push("-n".into());
            self.out.extend(value);
        }
    }

    /// `-L 10,20` stands for `FILE:10-20`, and `-L :name` for a function.
    fn blame_lines(&mut self, given: &str) {
        let number = |text: &str| text.parse::<usize>().ok().filter(|n| *n > 0);
        let range = given.split_once(',').unwrap_or((given, ""));
        let lines = match (number(range.0), range.1) {
            (Some(start), "") => Some(format!("{start}-")),
            (Some(start), end) => match end.strip_prefix('+') {
                Some(count) => number(count).map(|count| format!("{start}-{}", start + count - 1)),
                None => number(end).map(|end| format!("{start}-{end}")),
            },
            _ => None,
        };
        match lines {
            Some(lines) => self.last.push(lines.into()),
            None => self.refuse(
                &format!("-L {given}"),
                "lines are given as FILE:10-40, and a function as FILE NAME",
            ),
        }
    }

    /// Where the patterns are in what the parser gets, and the paths.
    fn operands(&self, args: &[OsString]) -> (Vec<usize>, Vec<usize>) {
        let (mut patterns, mut paths) = (Vec::new(), Vec::new());
        let mut index = 0;
        let mut is_after = false;
        while let Some(arg) = args.get(index) {
            let text = arg.to_str().unwrap_or("");
            if is_after || !text.starts_with('-') || text == "-" {
                paths.push(index);
            } else if text == "--" {
                is_after = true;
            } else if text == "-e" {
                index += 1;
                patterns.push(index);
            } else {
                let mut chars = text.chars().skip(1);
                let has_value = match text.strip_prefix("--") {
                    Some(name) => self.own.long.get(name),
                    None => chars.next().and_then(|option| self.own.short.get(&option)),
                };
                let is_attached = !text.starts_with("--") && chars.next().is_some();
                index += usize::from(has_value == Some(&true) && !is_attached);
            }
            index += 1;
        }
        if patterns.is_empty() && !paths.is_empty() {
            patterns.push(paths.remove(0));
        }
        patterns.retain(|index| *index < args.len());
        (patterns, paths)
    }

    /// `--include`, `--exclude` and `--exclude-dir` also hold for what is named,
    /// as the shell does with `*`. `-g` does not.
    fn leave_out_named(&self, args: &mut Vec<OsString>) -> Result<(), Error> {
        let (_, paths) = self.operands(args);
        let globs = args.windows(2).filter(|pair| pair[0] == "-g");
        let globs = globs.map(|pair| pair[1].to_string_lossy().into_owned());
        let globs = Globs::new(globs.collect())?;
        let is_left_out = |index: &usize| {
            let path = Path::new(&args[*index]);
            path.file_name().is_some() && path.exists() && !globs.admits_name(path)
        };
        let left_out: Vec<usize> = paths.iter().copied().filter(is_left_out).collect();
        if !left_out.is_empty() && left_out.len() == paths.len() {
            return Err(Error::new(
                ErrorCode::NotFound,
                "no match: --include and --exclude leave out all paths that are given",
            ));
        }
        for index in left_out.into_iter().rev() {
            args.remove(index);
        }
        Ok(())
    }

    fn refuse(&mut self, option: &str, reason: &str) {
        self.refused.push((option.to_owned(), reason.to_owned()));
    }

    fn finish(mut self) -> Result<Vec<OsString>, Error> {
        if self.command == "blame" && !self.last.is_empty() {
            let lines: Vec<_> = std::mem::take(&mut self.last);
            let lines: Vec<&str> = lines.iter().filter_map(|one| one.to_str()).collect();
            let is_file = |arg: &&mut OsString| !arg.as_encoded_bytes().starts_with(b"-");
            if let Some(file) = self.out.iter_mut().find(is_file) {
                file.push(format!(":{}", lines.join(",")));
            }
        }
        let has_pattern = self.operands > 0 || !self.after.is_empty();
        if self.asks_for_help && !has_pattern && self.out.is_empty() {
            return Ok(vec!["-h".into()]);
        }
        let chooses_names = !self.first.is_empty() || !self.last.is_empty();
        let mut args = std::mem::take(&mut self.first);
        args.append(&mut self.out);
        args.append(&mut self.last);
        args.append(&mut self.after);
        if self.is_basic {
            for index in self.operands(&args).0 {
                if let Some(pattern) = args[index].to_str()
                    && let Some(here) = grep_syntax::readings(pattern).into_iter().next()
                {
                    args[index] = here.into();
                }
            }
        }
        if chooses_names && self.command == "search" && !self.lists_files {
            self.leave_out_named(&mut args)?;
        }
        if self.lists_files {
            let chooses = args
                .iter()
                .any(|arg| arg.as_encoded_bytes().starts_with(b"-"));
            let start: &[&str] = if chooses {
                &["ard", "search", "", "-l"]
            } else {
                &["ard", "outline"]
            };
            let note = "'ard search' looks for a pattern, and has no --files; to list files";
            return Err(refusal(note, start, &args));
        }
        if self.refused.is_empty() {
            if self.is_recursive {
                args.insert(0, "-r".into());
            }
            return Ok(args);
        }
        let command = &self.command;
        let reasons = self.refused.iter();
        let reasons: Vec<String> = reasons
            .map(|(option, reason)| {
                format!("'ard {command}' has no {}: {reason}", on_one_line(option))
            })
            .collect();
        let message = reasons.join("\n");
        if self
            .refused
            .iter()
            .any(|(option, _)| option.starts_with("-f "))
        {
            return Err(Error::new(ErrorCode::Usage, message));
        }
        let label = match self.refused.len() {
            1 => "without it",
            _ => "without them",
        };
        Err(refusal(
            &format!("{message}\n{label}"),
            &["ard", command],
            &args,
        ))
    }
}

fn refusal(message: &str, start: &[&str], args: &[OsString]) -> Error {
    let start = start.iter().map(OsString::from);
    let command: Vec<OsString> = start.chain(args.iter().cloned()).collect();
    let mut message = message.to_owned();
    if let Some(command) = command_line(&command) {
        message += &format!(": {command}");
    }
    Error::new(ErrorCode::Usage, message)
}
