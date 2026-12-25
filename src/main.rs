mod habits;
mod shim_calls;

use std::ffi::{OsStr, OsString};
use std::io::{self, IsTerminal, Write};
use std::mem::ManuallyDrop;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::exit;

use ard::config::{self, Config, OnInvalid, Overrides};
use ard::diff;
use ard::digest;
use ard::files::Filter;
use ard::history::{blame, log, version};
use ard::lookup::{self, Request};
use ard::model::{Envelope, Error, ErrorCode, ExitCode};
use ard::outlines;
use ard::places::{self, Place};
use ard::reader::{self, Selection, Span};
use ard::search::{self, Globs, Listing, Query};
use ard::shim::{self, install};
use ard::similar;
use ard::symbol::{self, NotFound};
use clap::{CommandFactory, Parser};

const COMMANDS: [&str; 11] = [
    "read", "outline", "symbol", "search", "diff", "log", "blame", "shims", "exec", "env", "help",
];

/// Leads the calls that the files in a shim directory make. Not documented,
/// and unlikely as a file name.
const INTERNAL: &str = "__shim";

/// Keeps a PDF from taking all memory.
#[cfg(feature = "pdf")]
#[global_allocator]
static ALLOCATOR: ard::document::guard::Allocator = ard::document::guard::Allocator;

/// Runs before the Rust runtime changes what a shim has to pass on.
#[cfg(unix)]
#[used]
#[cfg_attr(not(target_vendor = "apple"), unsafe(link_section = ".init_array"))]
#[cfg_attr(
    target_vendor = "apple",
    unsafe(link_section = "__DATA,__mod_init_func")
)]
static AT_STARTUP: extern "C" fn() = shim::sys::note_startup_state;

/// Commands of the 1.0 interface that this build does not implement yet.
/// Each one moves to a variant of `Command` when it is written.
const PLANNED: [&str; 2] = ["batch", "mcp"];

/// Read code within a fixed character budget.
#[derive(Parser)]
#[command(
    version,
    arg_required_else_help = true,
    after_help = "\
        Which command to use:\n  \
          ard search PATTERN [PATH]  find where something is; 'foo|bar' finds either word\n  \
          ard search PATTERN -W      find it and print the functions it is in, whole\n  \
          ard search PATTERN -l      list the files it is in; -c counts, -g '*.rs' narrows\n  \
          ard outline [DIR]          see which files there are and what each defines\n  \
          ard outline FILE           see what a file of code, Markdown or data holds\n  \
          ard symbol NAME...         get functions or types whole, wherever they are\n  \
          ard read FILE -s 40 -e 80  read other lines, or files that are not source code\n  \
          ard read a.rs:10-40,80-95 b.rs c.rs:200-   read several places at once\n  \
          ard read a.pdf:3-5         read pages of a PDF; Jupyter notebooks work, too\n  \
          ard diff                   see what changed in a git or jj repository\n  \
          ard log [FILE [NAME]]      list the commits that changed a file or function\n  \
          ard blame FILE[:LINES]     see which commit each line is from\n  \
          COMMAND 2>&1 | ard         see the start, the end and the errors of long output\n  \
          ard read FILE --log        the same for a saved log\n\n\
        'read', 'outline', 'symbol' and 'blame' also take a file as it was in a commit,\n\
        written as in git: ard read HEAD~3:src/a.rs, ard symbol v1.0:src/a.rs NAME.\n\n\
        Start with 'ard outline' in a directory that you do not know, instead of ls, find\n\
        or wc. If you know a name, 'ard symbol' finds its definition without a search.\n\n\
        One command for several places is shorter than several commands. Use -W for a name\n\
        with few matches; if there may be many, search without it first.\n\n\
        Each line of code is printed as its number, a tab and the code. A mark after the\n\
        number tells a match (:), an added (+) or a removed line (-). To read code without\n\
        editing or citing it, add -N to 'read' or 'symbol': that leaves the numbers out.\n\n\
        In a long source file, take the outline first, then only the symbols you need,\n\
        instead of reading all of it. Functions of 100 lines or more are listed with their\n\
        larger parts, marked 'block', so that you can read one of these.\n\n\
        Output that was cut short ends with 'next:' and the command that prints more. If\n\
        you need more, run that command as it stands instead of raising the limits. With\n\
        --json, 'next' is an argument array.\n\n\
        After 'COMMAND | ard', the exit code is that of ard, not of COMMAND, unless bash\n\
        or zsh ran 'set -o pipefail' before. What ard left out of a pipe is gone. If\n\
        COMMAND is slow, save its output instead, which keeps both:\n  \
          COMMAND > out.log 2>&1; echo \"exit code $?\"; ard read out.log --log\n\n\
        Exit codes: 0 success, even if cut short; 1 nothing found; 2 error; 3 several\n\
        symbols have the name: take a longer name from the list, or add '--line N'.\n\n\
        'ard <FILE>' is short for 'ard read <FILE>'. A command name wins over a file of\n\
        that name; read such a file with 'ard ./<FILE>'."
)]
struct Cli {
    /// Print the result as one JSON object
    #[arg(long, global = true)]
    json: bool,

    /// Character budget for the output body [env: ARD_MAX_CHARS] [default: 12000]
    #[arg(long, global = true, value_name = "N", value_parser = config::parse_limit)]
    max_chars: Option<NonZeroUsize>,

    /// Characters shown of a single line [env: ARD_MAX_LINE_LEN] [default: 300]
    #[arg(long, global = true, value_name = "N", value_parser = config::parse_limit)]
    max_line_len: Option<NonZeroUsize>,

    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Print lines of text files, numbered
    #[command(after_help = "\
        Several places can be read at once, and share one budget:\n  \
          ard read a.rs:10-40,80-95     two ranges of a file\n  \
          ard read a.rs:10-40 b.rs c.rs:200-  a range, a whole file, and from line 200 on\n  \
          ard read a.rs b.rs -n 30      the first 30 lines of each\n\n\
        With -N, the code is printed as it is in the file. The first line still tells where\n\
        it starts and ends, and a line such as '-- lines 80-95' starts the next range.\n\n\
        -20 is short for -n 20, as in head, and -n +20 starts at line 20, as in tail.\n\n\
        Output that does not fit the budget ends with the command that continues it.\n\
        Files that are not UTF-8 or UTF-16 with a byte order mark are decoded with a\n\
        guessed encoding, which the first line names. Invalid bytes in UTF-8 text are\n\
        replaced by U+FFFD and counted in the first line. Binary files are refused.\n\n\
        A Jupyter notebook is shown as its cells with their text output, without images.\n\
        Its line numbers are those of the file, where each line is a JSON string, unless\n\
        the first line says otherwise. --raw shows the file as it is.\n\n\
        Of a PDF, the text is shown page by page, without line numbers. Pages take the\n\
        place of lines: 'ard read a.pdf:3-5' reads pages 3 to 5. Pages that are only\n\
        images, such as scans, have no text to show, which is said in their place.\n\n\
        HEAD~3:src/a.rs is the file as it was in that commit, and :src/a.rs as it is\n\
        staged. In jj, use -r, which holds for all files that are given.\n\n\
        With --log, and for 'COMMAND 2>&1 | ard' or 'ard -', a text that does not fit the\n\
        budget is shown by its start, its end and the lines that look like errors, with\n\
        what belongs to them. Lines such as '[ard: lines 19-400 left out: 2 errors]' stand\n\
        for the rest. Errors are told by the forms that common tools use, so one can be\n\
        missed: that none was recognised does not prove success. Warnings are not looked\n\
        for. Colours, overwritten progress messages and repeated lines are left out.")]
    Read(ReadArgs),

    /// List the symbols of source files, the parts of Markdown, JSON, YAML and TOML, or the
    /// files of directories
    #[command(after_help = "\
        A directory gives one line per file: its name, how many lines it has, and what it\n\
        defines, as in 'reader.rs 120 | Reader{open, close}, parse, +3'. Members of a type\n\
        are in braces, and '+3' means that there are 3 more names. Constants are only\n\
        named if there is nothing else. The files of a directory follow a line with its\n\
        path; those that ard cannot parse share the line 'others:'.\n\n\
        A large directory is shortened to fit: 'src/net/ 40 files (38 rs)' stands for a\n\
        directory that is not listed. Outline that one to look into it. With a larger\n\
        --max-chars more is listed; a smaller one is enough to see which files there are.\n\
        Files that .gitignore or .ignore exclude and hidden files are left out.\n\n\
        A file gives one line per symbol: first and last line, kind, qualified name and\n\
        signature. Fields and local variables are not listed. Languages: Rust, Python,\n\
        TypeScript, TSX, JavaScript, JSX, Go, C, C++, Java, C#, Ruby, Kotlin, Swift\n\
        and Shell, told by the file extension, or else by the '#!' in the first line.\n\n\
        Of a Markdown file, each line gives the first and last line of a section and its\n\
        heading. A section includes those below it.\n\n\
        Of a JSON, YAML or TOML file, each line gives a key and the names of those below it,\n\
        as in '4-7 scripts | 2 keys: build, test'. Values are left out. The items of a list\n\
        are numbered from 0 and shown with their name, title or id. Large files are\n\
        summed up; 'ard symbol FILE KEY' finds what is not listed as well.\n\n\
        Under a function of 100 lines or more, lines marked 'block' show its larger\n\
        parts, such as calls with a closure, conditions and loops. Read just the one you\n\
        need with 'ard read FILE -s START -e END', or by its name with 'ard symbol'.\n\n\
        'next:' lists the remaining symbols. If only a signature was cut, the outline is\n\
        complete: 'full signature:' is there in case you need the rest of it.\n\n\
        'partial: could not parse line 7' means that this line was not understood, and\n\
        symbols can be missing or incomplete around it.")]
    Outline {
        /// Source files or directories [default: the current directory]
        #[arg(value_name = "PATH")]
        paths: Vec<PathBuf>,

        /// Leave out the first N symbols, or lines of a directory, to continue an outline
        #[arg(long, value_name = "N", default_value_t = 0, hide_default_value = true)]
        skip: usize,

        #[command(flatten)]
        filter: FilterArgs,

        #[command(flatten)]
        at: At,
    },

    /// Print functions, types and other symbols by name
    #[command(
        override_usage = "ard symbol [OPTIONS] [PATH] <NAME>...",
        after_help = "\
        Where to look:\n  \
          ard symbol open                in all source files below this directory\n  \
          ard symbol src/net open close  in one directory, for two names\n  \
          ard symbol a.rs open           in one file\n\n\
        The first of several arguments is the path if there is such a file or directory,\n\
        or else the last one, unless a symbol has that name. If the path is a name all\n\
        the same, put '.' before the names.\n\n\
        NAME is a name such as 'open', or a qualified one such as 'Reader::open' or\n\
        'Reader.open'. '::open' is only the outermost one. If several symbols have the\n\
        name, they are listed and the exit code is 3. If none has it, the parts of long\n\
        functions that 'ard outline' marks 'block' are searched, such as 'LazyColumn'.\n\n\
        In a Markdown file, NAME is a heading, or how it starts: '2.3' for '2.3 Names'.\n\
        'Setup::Linux' is the one below 'Setup'. In a directory, it has to be the whole\n\
        heading, and symbols in code come first.\n\n\
        In a JSON, YAML or TOML file, NAME is a key or a path such as 'jobs.test.steps[2]',\n\
        or its end. An item also goes by its name, title or id, as in\n\
        'ard symbol Cargo.lock serde.version'. Directories are not searched for keys.\n\n\
        'see also:' tells which other files declare the symbol or add to it, such as a\n\
        header in C or an extension in Swift."
    )]
    Symbol {
        /// Names of symbols; before or after them, the file or directory to look in
        #[arg(required = true, value_name = "NAME")]
        args: Vec<OsString>,

        /// Of several symbols with the name in a file, print the innermost one that holds line N
        #[arg(long, value_name = "N", value_parser = config::parse_limit)]
        line: Option<NonZeroUsize>,

        /// Print the code only, without line numbers
        #[arg(short = 'N', long = "no-line-number")]
        no_line_numbers: bool,

        /// Pass over the first N of the symbols that have the name in a directory
        #[arg(long, value_name = "N", default_value_t = 0, hide_default_value = true)]
        skip: usize,

        #[command(flatten)]
        filter: FilterArgs,

        #[command(flatten)]
        at: At,
    },

    /// Find lines that match a regular expression
    #[command(
        args_override_self = true,
        override_usage = "ard search [OPTIONS] <PATTERN> [PATH]...\n       \
                          ard search [OPTIONS] -e <PATTERN>... [PATH]...",
        after_help = "\
        PATTERN has the syntax of the Rust regex crate and is matched against one line at\n\
        a time. It differs from that of grep:\n  \
          foo|bar     finds foo or bar; in grep that is foo\\|bar\n  \
          foo\\(       finds foo( ; in grep that is foo(\n  \
          \\d \\w \\b    also work, for all of Unicode\n  \
          (?=x) \\1    look-around and backreferences do not exist\n\
        Use -F to search for plain text, and '--' before a pattern that starts with '-'.\n\n\
        Commands written for grep or ripgrep mostly work as they are, such as\n\
        ard search -rnE 'foo|bar' src --include='*.py' -A 3\n\
        Options for what is the case anyway, such as -r, -n, -H, -h, -E, -P, -s and\n\
        --color, change nothing. For what ard does not have, such as --column or -U, there\n\
        is an error with the command that works. Some differ:\n  \
          -m MAX    counts over all files, not in each\n  \
          -L        lists files without a match; to follow links as in 'rg -L', use --follow\n  \
          -c        counts matching lines, also with -o\n  \
          -t, -g    a file has to pass both; neither holds for a file given as PATH\n  \
          -R        follows symbolic links, but -r does not, as in grep\n\n\
        Results are in path order and always the same. Files that .gitignore or .ignore\n\
        exclude, hidden files, binary files and symbolic links are left out. Output that\n\
        does not fit the limits ends with the command that continues it. The first line\n\
        gives the total, as in 'matches 1-20 of 137 in 5 of 23 files': if far more is left\n\
        than you want to read, search for something narrower or in a subdirectory.\n\n\
        -l and -c print one file per line instead: 'src/a.rs', or 'src/a.rs:12' for 12\n\
        matching lines. Files without a match are left out. All others are listed, up to\n\
        the character budget; here, -m and --skip count files. -L wins over -c, and -c\n\
        over -l.\n\n\
        -g limits which files in a directory are searched. Quote it, and repeat it for\n\
        several globs; the last one that matches a file decides:\n  \
          -g '*.{ts,tsx}'         by name, on every level\n  \
          -g 'src/**/*.rs'        by path, from the current directory or from PATH\n  \
          -g src -g '!src/gen'    a directory, without a part of it\n\
        It only narrows: for ignored or hidden files, add --no-ignore or --hidden.\n\n\
        A ':' after the line number marks a match, where lines of context are shown, too.\n\
        -o shows no context.\n\n\
        -W shows the function or type around each match, each one once. Of one with more\n\
        than 100 lines, it shows the innermost block that is shorter, or else 3 lines on\n\
        each side of the match, below a line such as '@@ function run, lines 40-310'.\n\
        Outside of functions and in other files, Markdown included, it shows these 3 lines\n\
        as well."
    )]
    Search(SearchArgs),

    /// Show what changed in a git or jj repository
    #[command(after_help = "\
        Without revisions, that is every change since the last commit: staged, not staged,\n\
        and new files that are not tracked yet. A change that fits the budget is printed\n\
        whole. Of a larger one, each file gets one line with the functions and types that\n\
        changed: '+' marks new ones, '-' those that are gone. Then ask for what you need:\n  \
          ard diff src/a.rs         the change of one file; a directory works, too\n  \
          ard diff src/a.rs open    the change inside one function or type\n  \
          ard diff src/a.rs --stat  every function that changed in the file\n\n\
        In git, revisions come first, as in 'git diff': A, A B, A..B or A...B. They can be\n\
        kept apart from the file with '--'. In jj, use -r, --from and --to, as in 'jj diff'.\n\
        In a repository of both, either form works.\n\n\
        '+' and '-' follow the number of an added or removed line. Removed lines have their number in the old file, all others in the new one.\n\
        Nothing is changed in the repository. The output is no patch: to apply or save a\n\
        change, use 'git diff' itself.")]
    Diff(DiffArgs),

    /// List the commits of a repository, a file or a function
    #[command(after_help = "\
        Newest first, each with its short name, date and subject:\n  \
          ard log                   the last 20 commits\n  \
          ard log src/a.rs          those that changed a file, also under older names\n  \
          ard log src/a.rs open     those that changed the lines of one function or type\n  \
          ard log v1.0..v1.1 src    those of a range that changed something in a directory\n\n\
        The names can be used in other commands: 'ard diff 1a2b3c4^ 1a2b3c4' shows what a\n\
        commit changed, 'ard read 1a2b3c4:src/a.rs' the file as it was then. Above\n\
        'renamed from', use the new name of the file, and the old one below.\n\n\
        In jj, use -r for revisions, as in 'jj log'. In a repository of both, git answers\n\
        unless -r is given. The addresses of authors are never printed.")]
    Log(LogArgs),

    /// Show which commit last changed each line of a file
    #[command(after_help = "\
        Lines in a row that are from the same commit take one line, without the code:\n  \
          ard blame src/a.rs:10-40        some lines of a file\n  \
          ard blame src/a.rs open         one function or type\n  \
          ard blame 1a2b3c4^:src/a.rs     before commit 1a2b3c4\n\n\
        A commit is told once, and only its name is repeated after that. For everything\n\
        that happened to a function, use 'ard log FILE NAME'.")]
    Blame(BlameArgs),

    /// Create stand-ins for sed, cat, head, tail and grep
    #[command(after_help = "\
        A stand-in prints like 'ard read' where its output goes straight to the caller\n\
        of 'ard exec', and runs the system command everywhere else. Nothing outside DIR\n\
        is changed, and no file that ard did not create is replaced. Run it again after\n\
        an update.")]
    Shims {
        /// Directory for the stand-ins, such as ~/.ard/shims
        dir: PathBuf,

        /// Only check that they are complete and from this version
        #[arg(long)]
        check: bool,
    },

    /// Run a command with the stand-ins active
    #[command(after_help = "\
        For programs that run every command of an agent through one command line:\n\
        ard exec -- bash -c \"$COMMAND\"")]
    Exec {
        /// Directory made by 'ard shims' [env: ARD_SHIM_DIR] [default: ~/.ard/shims]
        #[arg(long, value_name = "DIR")]
        shims: Option<PathBuf>,

        /// Command and its arguments
        #[arg(last = true, required = true)]
        command: Vec<OsString>,
    },

    /// Print shell commands that activate the stand-ins for bash -c
    #[command(after_help = "\
        For agents that run every command with 'bash -c'. Before starting one:\n\
        eval \"$(ard env ~/.ard/shims)\"")]
    Env {
        /// Directory made by 'ard shims'
        dir: PathBuf,
    },
    #[command(external_subcommand)]
    Planned(Vec<OsString>),
}

#[derive(clap::Args)]
struct ReadArgs {
    /// Files, each with the lines to read if not all, as in a.rs:10-40,80-95; or
    /// '-' for output that is piped in
    #[arg(required = true, value_name = "FILE[:LINES]")]
    files: Vec<OsString>,

    /// First line [default: 1]
    #[arg(short, long, value_name = "START", value_parser = config::parse_limit)]
    start: Option<NonZeroUsize>,

    /// Last line, included
    #[arg(short, long, value_name = "END", value_parser = config::parse_limit)]
    end: Option<NonZeroUsize>,

    /// Number of lines, instead of -e
    #[arg(short = 'n', long, value_name = "LIMIT", value_parser = config::parse_limit)]
    #[arg(conflicts_with = "end")]
    limit: Option<NonZeroUsize>,

    /// Only the last N lines of a file
    #[arg(long, value_name = "N", value_parser = config::parse_limit)]
    #[arg(conflicts_with_all = ["start", "end", "limit", "col"])]
    tail: Option<NonZeroUsize>,

    /// Print only line START, from column N on, without the line limit
    #[arg(long, value_name = "N", value_parser = config::parse_limit)]
    #[arg(requires = "start", conflicts_with_all = ["end", "limit"])]
    col: Option<NonZeroUsize>,

    /// Print the code only, without line numbers
    #[arg(short = 'N', long = "no-line-number")]
    no_line_numbers: bool,

    /// Take the file as a log: print its start, its end and the errors in it
    #[arg(long, conflicts_with_all = ["start", "end", "limit", "tail", "col", "raw"])]
    log: bool,

    /// Show the JSON of a notebook as it is in the file
    #[arg(long)]
    raw: bool,

    #[command(flatten)]
    at: At,
}

#[derive(clap::Args, Clone)]
struct At {
    /// Read the file as it was in this revision of git or jj
    #[arg(short = 'r', long = "revision", value_name = "REVISION")]
    revision: Option<String>,
}

impl At {
    fn file(&self, file: &Path) -> Result<PathBuf, Error> {
        match &self.revision {
            Some(revision) => version::at(revision, file),
            None => Ok(places::undo_git_bash(file.as_os_str()).into()),
        }
    }

    /// Without files, commands look at the current directory, which can only be
    /// done as it is now.
    fn files(&self, files: &[PathBuf]) -> Result<Vec<PathBuf>, Error> {
        if self.revision.is_some() && files.is_empty() {
            return Err(Error::new(ErrorCode::Usage, "-r needs the name of a file"));
        }
        files.iter().map(|file| self.file(file)).collect()
    }
}

#[derive(clap::Args)]
struct LogArgs {
    /// A revision or range of git, then a file, then a name in it; each may be left out
    #[arg(value_name = "REVISION|FILE|NAME")]
    args: Vec<OsString>,

    /// A file, and a name in it
    #[arg(last = true, value_name = "FILE")]
    operands: Vec<OsString>,

    /// In jj, the revisions to list [default: ::@]
    #[arg(short, long, value_name = "REVSET")]
    revisions: Option<String>,

    /// Of several symbols with the name, take the innermost one that holds line N
    #[arg(long, value_name = "N", value_parser = config::parse_limit)]
    line: Option<NonZeroUsize>,

    /// Print whole messages, and authors
    #[arg(long)]
    full: bool,

    /// Commits to list [default: 20]
    #[arg(short = 'n', value_name = "LIMIT", value_parser = config::parse_limit)]
    limit: Option<NonZeroUsize>,

    /// Pass over the first N commits
    #[arg(long, value_name = "N", default_value_t = 0, hide_default_value = true)]
    skip: usize,
}

#[derive(clap::Args, Clone)]
struct BlameArgs {
    /// A file, with the lines to look at if not all, as in a.rs:10-40,80-95
    #[arg(value_name = "FILE[:LINES]")]
    file: OsString,

    /// Name of a function or type, instead of lines
    name: Option<String>,

    /// Of several symbols with the name, take the innermost one that holds line N
    #[arg(long, value_name = "N", value_parser = config::parse_limit)]
    line: Option<NonZeroUsize>,

    #[command(flatten)]
    at: At,
}

/// Which files of a directory to take.
#[derive(clap::Args)]
struct FilterArgs {
    /// In directories, take files that .gitignore and .ignore exclude, too
    #[arg(long)]
    no_ignore: bool,

    /// In directories, take hidden files, too; .git only together with --no-ignore
    #[arg(long)]
    hidden: bool,
}

impl FilterArgs {
    fn filter(&self) -> Filter {
        Filter {
            no_ignore: self.no_ignore,
            hidden: self.hidden,
        }
    }
}

#[derive(clap::Args)]
struct SearchArgs {
    /// Regular expression to look for
    #[arg(required_unless_present = "patterns")]
    pattern: Option<OsString>,

    /// Look for this pattern, too; with -e, all other arguments are paths
    #[arg(
        short = 'e',
        long = "regexp",
        value_name = "PATTERN",
        allow_hyphen_values = true
    )]
    patterns: Vec<String>,

    /// Files or directories to search [default: the current directory]
    #[arg(value_name = "PATH")]
    paths: Vec<PathBuf>,

    /// List the files with a match, and no lines
    #[arg(short = 'l', long = "files-with-matches")]
    names: bool,

    /// Print the number of matching lines of each file, and no lines
    #[arg(short, long)]
    count: bool,

    /// List the files without a match
    #[arg(short = 'L', long = "files-without-match")]
    lacking: bool,

    /// Print nothing; the exit code is 0 if there is a match, else 1
    #[arg(short, long)]
    quiet: bool,

    /// Search only files that GLOB matches, or with '!GLOB' only others
    #[arg(short = 'g', long = "glob", value_name = "GLOB")]
    globs: Vec<String>,

    /// Search only files of this type, such as rust, py or ts, as in ripgrep
    #[arg(short = 't', long = "type", value_name = "TYPE")]
    types: Vec<String>,

    /// Leave out files of this type
    #[arg(short = 'T', long = "type-not", value_name = "TYPE")]
    types_not: Vec<String>,

    /// Print the whole function or type that each match is in
    #[arg(short = 'W', long = "function-context")]
    whole: bool,

    /// Lines of context on each side of a match [default: 0, or 3 with -W]
    #[arg(short = 'C', long, value_name = "N")]
    context: Option<usize>,

    /// Lines of context after a match, whatever -C says
    #[arg(short = 'A', long = "after-context", value_name = "N")]
    after: Option<usize>,

    /// Lines of context before a match, whatever -C says
    #[arg(short = 'B', long = "before-context", value_name = "N")]
    before: Option<usize>,

    /// Print only what matches of each line, every match on a line of its own
    #[arg(short, long)]
    only_matching: bool,

    /// Find the lines that do not match
    #[arg(short = 'v', long = "invert-match")]
    invert: bool,

    /// Ignore case
    #[arg(short, long)]
    ignore_case: bool,

    /// Ignore case unless PATTERN has an uppercase letter
    #[arg(short = 'S', long)]
    smart_case: bool,

    /// Take PATTERN as plain text
    #[arg(short = 'F', long = "fixed-strings")]
    fixed: bool,

    /// Match only whole words
    #[arg(short = 'w', long = "word-regexp")]
    words: bool,

    /// Match only whole lines
    #[arg(short = 'x', long = "line-regexp")]
    whole_line: bool,

    /// Print no line numbers
    #[arg(short = 'N', long = "no-line-number")]
    no_line_numbers: bool,

    /// Matching lines to print, over all files [env: ARD_MAX_MATCHES] [default: 20]; with -l
    /// and -c, files [default: all]
    #[arg(short, long = "max-count", value_name = "MAX", value_parser = config::parse_limit)]
    max_matches: Option<NonZeroUsize>,

    /// Pass over the first N matching lines; files with -l and -c
    #[arg(long, value_name = "N", default_value_t = 0)]
    skip: usize,

    /// Search files that .gitignore and .ignore exclude, too
    #[arg(long)]
    no_ignore: bool,

    /// Search hidden files, too; .git only together with --no-ignore
    #[arg(long)]
    hidden: bool,

    /// Follow symbolic links in directories
    #[arg(long)]
    follow: bool,

    /// Go down at most N levels of directories; 1 is for the files right in PATH
    #[arg(long, value_name = "N")]
    max_depth: Option<usize>,
}

#[derive(clap::Args)]
struct DiffArgs {
    /// Revisions of git, then a file, then a name in it; each may be left out
    #[arg(value_name = "REVISION|FILE|NAME")]
    args: Vec<OsString>,

    /// A file, and a name in it
    #[arg(last = true, value_name = "FILE")]
    operands: Vec<OsString>,

    /// In git, only what is staged
    #[arg(long, visible_alias = "cached", conflicts_with_all = ["revisions", "from", "to"])]
    staged: bool,

    /// In jj, the changes in these revisions [default: @]
    #[arg(short, long, value_name = "REVSET", conflicts_with_all = ["from", "to"])]
    revisions: Option<String>,

    /// In jj, compare from this revision [default: @]
    #[arg(long, value_name = "REVSET")]
    from: Option<String>,

    /// In jj, compare to this revision [default: @]
    #[arg(long, value_name = "REVSET")]
    to: Option<String>,

    /// Print an overview, even if the whole change is short or in one file
    #[arg(long)]
    stat: bool,

    /// Pass over the first N files, symbols or lines, to continue an output
    #[arg(long, value_name = "N", default_value_t = 0, hide_default_value = true)]
    skip: usize,

    /// Print only the line after the skipped ones, from column N on
    #[arg(long, value_name = "N", value_parser = config::parse_limit)]
    #[arg(conflicts_with = "stat")]
    col: Option<NonZeroUsize>,
}

impl DiffArgs {
    fn query(&self) -> diff::Query {
        diff::Query {
            request: diff::Request {
                args: self.args.clone(),
                operands: self.operands.clone(),
                is_staged: self.staged,
                revisions: self.revisions.clone(),
                from: self.from.clone(),
                to: self.to.clone(),
            },
            stat: self.stat,
            skip: self.skip,
            col: self.col.map(NonZeroUsize::get),
        }
    }
}

impl SearchArgs {
    /// Counts say all that names do.
    fn listing(&self) -> Option<Listing> {
        if self.lacking {
            Some(Listing::Lacking)
        } else if self.count {
            Some(Listing::Counts)
        } else {
            self.names.then_some(Listing::Names)
        }
    }

    fn query(&self) -> Result<Query, Error> {
        let usage = |message: &str| Error::new(ErrorCode::Usage, message);
        let mut paths = self.paths.clone();
        let mut patterns = self.patterns.clone();
        if let Some(first) = &self.pattern {
            if patterns.is_empty() {
                let pattern = first.to_str().map(str::to_owned);
                patterns.push(pattern.ok_or_else(|| usage("the pattern is not valid Unicode"))?);
            } else {
                paths.insert(0, first.into());
            }
        }
        if paths.iter().any(|path| path == Path::new("-")) {
            return Err(usage(
                "standard input cannot be searched; use './-' for a file called '-'",
            ));
        }
        if self.only_matching && self.invert && self.listing().is_none() {
            return Err(usage(
                "-o shows what matches, and with -v there is nothing that does; leave out one",
            ));
        }
        let ignores_case = || {
            self.smart_case
                && !patterns
                    .iter()
                    .any(|one| search::has_uppercase(one, self.fixed))
        };
        let ignore_case = self.ignore_case || ignores_case();
        let context = self
            .context
            .unwrap_or_else(|| Query::default_context(self.whole));
        // Several of them are one regular expression.
        let (pattern, fixed) = match &patterns[..] {
            [one] => (one.clone(), self.fixed),
            _ => (search::any_of(&patterns, self.fixed), false),
        };
        Ok(Query {
            pattern,
            paths,
            globs: Globs::new(self.globs.clone())?.with_types(&self.types, &self.types_not)?,
            listing: self.listing(),
            before: self.before.unwrap_or(context),
            after: self.after.unwrap_or(context),
            whole: self.whole,
            only_matching: self.only_matching,
            ignore_case,
            fixed,
            words: self.words,
            whole_line: self.whole_line,
            invert: self.invert,
            skip: self.skip,
            no_ignore: self.no_ignore,
            hidden: self.hidden,
            follow: self.follow,
            max_depth: self.max_depth,
        })
    }
}

impl ReadArgs {
    /// The lines given by options, which hold for every file.
    fn selection(&self) -> Selection {
        if let Some(count) = self.tail {
            return Selection::Last { count: count.get() };
        }
        let start = self.start.map_or(1, NonZeroUsize::get);
        if let Some(col) = self.col {
            let col = col.get();
            return Selection::Column { line: start, col };
        }
        let last_of = |limit: NonZeroUsize| start.saturating_add(limit.get() - 1);
        let end = self.end.map(NonZeroUsize::get);
        let end = end.or(self.limit.map(last_of));
        Selection::Lines { start, end }
    }

    fn has_no_selection(&self) -> bool {
        let given = [self.start, self.end, self.limit, self.tail];
        given.iter().all(Option::is_none)
    }

    fn places(&self) -> Result<Vec<Place>, Error> {
        let mut places: Vec<Place> = self
            .files
            .iter()
            .map(|arg| Place::parse(&places::undo_git_bash(arg)))
            .collect();
        if self.at.revision.is_some() {
            for place in &mut places {
                place.path = self.at.file(&place.path)?;
            }
        }
        if self.has_no_selection() {
            return Ok(places);
        }
        match self.selection() {
            Selection::Lines { start, end } => places::apply(&mut places, Span { start, end })?,
            _ if places.len() == 1 && places[0].spans.is_empty() => {}
            _ => {
                return Err(Error::new(
                    ErrorCode::Usage,
                    if self.tail.is_some() {
                        "--tail reads the end of one file, given without lines"
                    } else {
                        "--col reads one line of one file, given with -s"
                    },
                ));
            }
        }
        Ok(places)
    }
}

/// What a command prints, and its exit code.
struct Output {
    stdout: Vec<u8>,
    /// What went wrong while the rest worked.
    stderr: String,
    code: ExitCode,
}

impl From<Vec<u8>> for Output {
    fn from(stdout: Vec<u8>) -> Self {
        Self {
            stdout,
            stderr: String::new(),
            code: ExitCode::Success,
        }
    }
}

impl Output {
    /// Of several parts, some may have failed. JSON says so by itself.
    fn of_several(cli: &Cli, errors: Vec<String>, print: impl FnOnce() -> String) -> Self {
        let code = if errors.is_empty() {
            ExitCode::Success
        } else {
            ExitCode::Error
        };
        let end = if cli.json { "\n" } else { "" };
        let errors = errors.iter().map(|error| format!("error: {error}\n"));
        Self {
            stdout: (print() + end).into(),
            stderr: if cli.json {
                String::new()
            } else {
                errors.collect()
            },
            code,
        }
    }
}

struct Failure {
    command: Option<&'static str>,
    error: Error,
    /// Replaces the plain error message, in the format that was asked for.
    report: Option<String>,
}

impl Failure {
    fn new(command: Option<&'static str>, error: Error) -> Self {
        Self {
            command,
            error,
            report: None,
        }
    }
}

fn main() -> std::process::ExitCode {
    let mut args: Vec<OsString> = std::env::args_os().collect();
    if let Some(name) = args.first().and_then(|arg0| shim::invoked_as(arg0)) {
        exit(shim_calls::run_shim(name, &args));
    }
    if args.get(1).is_some_and(|arg| arg == INTERNAL) {
        exit(shim_calls::run_internal(&args[2..]));
    }
    let command = name_command(&mut args);
    let json = wants_json(&args);
    if let CommandName::Known(Some(name)) = command
        && let Some(index) = args.iter().skip(1).position(|arg| arg == name)
    {
        // Options before the name are those of all commands.
        let given = args.split_off(index + 2);
        match habits::translate(&Cli::command(), name, &given) {
            Ok(own) => args.extend(own),
            Err(error) => return report_failure(Failure::new(Some(name), error), json).into(),
        }
    }
    let result = match command {
        CommandName::Mistyped(error) => Err(Failure::new(Some("read"), error)),
        CommandName::Known(name) => match Cli::try_parse_from(&args) {
            Ok(cli) => run(&cli, name),
            Err(error) => return report_parse_error(&error, name, json).into(),
        },
    };
    let code = match result {
        Ok(output) => match emit(io::stdout(), output.stdout, output.code) {
            code if output.stderr.is_empty() => code,
            code => emit(io::stderr(), output.stderr, code),
        },
        Err(failure) => report_failure(failure, json),
    };
    digest::stdin::honour_signal();
    code.into()
}

fn run(cli: &Cli, name: Option<&'static str>) -> Result<Output, Failure> {
    #[cfg(feature = "pdf")]
    if matches!(cli.command, Command::Read(_)) {
        ard::document::guard::silence_panics();
    }
    if let Command::Symbol {
        args,
        line,
        skip,
        filter,
        at,
        ..
    } = &cli.command
    {
        let request = symbol_request(args, at).map_err(|error| Failure::new(name, error))?;
        let request = Request {
            line: line.map(NonZeroUsize::get),
            skip: *skip,
            filter: filter.filter(),
            ..request
        };
        let config = cli.config().map_err(|error| Failure::new(name, error))?;
        let request = request.with_directory_last(&config);
        return match (request.file(), &request.names[..]) {
            (Some(file), [symbol]) => print_symbol(cli, file, symbol, *line).map(Output::from),
            _ => print_symbols(cli, &request),
        };
    }
    if let Command::Search(args) = &cli.command
        && args.quiet
    {
        return find_quietly(cli, args).map_err(|error| Failure::new(name, error));
    }
    if let Command::Log(args) = &cli.command {
        return print_history(cli, args).map(Output::from);
    }
    if let Command::Blame(args) = &cli.command {
        return print_blame(cli, args).map(Output::from);
    }
    if let Command::Diff(args) = &cli.command {
        return print_diff(cli, args).map(Output::from);
    }
    let output = match &cli.command {
        Command::Read(args) => print_places(cli, args),
        Command::Outline {
            paths,
            skip,
            filter,
            at,
        } => at.files(paths).and_then(|paths| {
            let request = outlines::Request {
                paths,
                skip: *skip,
                filter: filter.filter(),
            };
            print_outlines(cli, &request)
        }),
        _ => answer(cli).map(Output::from),
    };
    output.map_err(|error| Failure::new(name, error))
}

/// `[PATH] NAME...`, where the path can be a version of a file.
fn symbol_request(args: &[OsString], at: &At) -> Result<Request, Error> {
    let mut args = args.to_vec();
    if let [first, _, ..] = &mut args[..] {
        *first = places::undo_git_bash(first);
    }
    let mut request = Request::parse(&args)?;
    if at.revision.is_some() {
        let files: Vec<PathBuf> = request.path.into_iter().collect();
        request.path = at.files(&files)?.pop();
    }
    Ok(request)
}

fn print_places(cli: &Cli, args: &ReadArgs) -> Result<Output, Error> {
    let (config, limits) = (cli.config()?, cli.limits());
    if args.log || args.files.iter().any(|file| file == "-") {
        return print_log(cli, args, &config, &limits);
    }
    let places = args.places()?;
    if let [place] = &places[..]
        && place.spans.len() <= 1
    {
        // One range of one file is the plain case.
        let selection = match place.spans[..] {
            [Span { start, end }] => Selection::Lines { start, end },
            _ => args.selection(),
        };
        let reading = reader::read(&place.path, selection, &config)?;
        return Ok(Output::from(if cli.json {
            json_line(&reading.to_envelope(&place.path, &limits))
        } else {
            reading.to_text(&place.path, &limits).into()
        }));
    }
    let readings = places::read(&places, &config);
    let errors = readings.errors().map(ToString::to_string).collect();
    Ok(Output::of_several(cli, errors, || {
        if cli.json {
            readings.to_json(&limits)
        } else {
            readings.to_text(&limits)
        }
    }))
}

/// Only the exit code tells, also with --json.
fn find_quietly(cli: &Cli, args: &SearchArgs) -> Result<Output, Error> {
    let is_found = search::is_found(&args.query()?, &cli.config()?)?;
    let code = if is_found {
        ExitCode::Success
    } else {
        ErrorCode::NotFound.exit_code()
    };
    Ok(Output {
        code,
        ..Output::from(Vec::new())
    })
}

fn print_outlines(cli: &Cli, request: &outlines::Request) -> Result<Output, Error> {
    let limits = cli.limits();
    // The process ends soon, which frees the syntax trees at once.
    let outlines = ManuallyDrop::new(outlines::outlines(request, &cli.config()?));
    if outlines.is_single()
        && let Some(error) = outlines.errors().next()
    {
        return Err(error.clone());
    }
    let errors = outlines.errors().map(ToString::to_string).collect();
    Ok(Output::of_several(cli, errors, || {
        if cli.json {
            outlines.to_json(&limits)
        } else {
            outlines.to_text(&limits)
        }
    }))
}

/// Standard input is always read this way: a range of it could not be followed
/// by the next one.
fn print_log(
    cli: &Cli,
    args: &ReadArgs,
    config: &Config,
    limits: &Overrides,
) -> Result<Output, Error> {
    let usage = |message: &str| Err(Error::new(ErrorCode::Usage, message));
    let [file] = &args.files[..] else {
        return usage("a log is read by itself: give one file, or '-' for standard input");
    };
    let path = (file != "-").then(|| args.at.file(Path::new(file)));
    let path = path.transpose()?;
    let path = path.as_deref();
    let digest = match path {
        Some(path) => digest::read_file(path, config)?,
        None if args.at.revision.is_some() => return usage("-r needs the name of a file"),
        None if !args.has_no_selection() => {
            return usage(
                "standard input is read once and as a whole; save the output to a file to read \
                 parts of it",
            );
        }
        None if io::stdin().is_terminal() => {
            return usage("standard input is a terminal; use './-' for a file called '-'");
        }
        None => digest::read_stream(digest::stdin::Input::open(), config)?,
    };
    Ok(Output::from(if cli.json {
        json_line(&digest.to_envelope(path, limits))
    } else {
        digest.to_text(path, limits).into()
    }))
}

impl Cli {
    fn limits(&self) -> Overrides {
        Overrides {
            max_chars: self.max_chars,
            max_line_len: self.max_line_len,
            max_matches: None,
            no_line_numbers: match &self.command {
                Command::Read(args) => args.no_line_numbers,
                Command::Symbol {
                    no_line_numbers, ..
                } => *no_line_numbers,
                Command::Search(args) => args.no_line_numbers,
                _ => false,
            },
            raw: matches!(&self.command, Command::Read(args) if args.raw),
        }
    }

    fn config(&self) -> Result<Config, Error> {
        let env = |name: &str| std::env::var_os(name);
        Config::resolve(&self.limits(), OnInvalid::Reject, env)
    }
}

/// Unlike other commands, this one can fail with something to choose from.
fn print_symbol(
    cli: &Cli,
    file: &Path,
    name: &str,
    line: Option<NonZeroUsize>,
) -> Result<Vec<u8>, Failure> {
    let limits = cli.limits();
    let line = line.map(NonZeroUsize::get);
    let result = cli.config().map_err(NotFound::from);
    let result = result.and_then(|config| symbol::symbol(file, name, line, &config));
    match result {
        Ok(extract) if cli.json => Ok(json_line(&extract.to_envelope(file, &limits))),
        Ok(extract) => Ok(extract.to_text(file, &limits).into()),
        Err(not_found) => Err(with_choices(cli, "symbol", not_found, name)),
    }
}

fn with_choices(cli: &Cli, command: &'static str, not_found: NotFound, name: &str) -> Failure {
    let NotFound { error, choices } = not_found;
    let report = choices.map(|choices| {
        if cli.json {
            choices.to_envelope(command, error.clone()).to_json() + "\n"
        } else {
            format!("error: {error}\n{}", choices.to_text(name))
        }
    });
    Failure {
        report,
        ..Failure::new(Some(command), error)
    }
}

fn print_history(cli: &Cli, args: &LogArgs) -> Result<Vec<u8>, Failure> {
    let limits = cli.limits();
    let query = log::Query {
        args: args.args.clone(),
        operands: args.operands.clone(),
        revisions: args.revisions.clone(),
        line: args.line.map(NonZeroUsize::get),
        full: args.full,
        limit: args.limit.map(NonZeroUsize::get),
        skip: args.skip,
    };
    let result = cli.config().map_err(NotFound::from);
    match result.and_then(|config| log::log(&query, &config)) {
        Ok(log) if cli.json => Ok(json_line(&log.to_envelope(&limits))),
        Ok(log) => Ok(log.to_text(&limits).into()),
        Err(not_found) => {
            // Only a name can lead to a choice, and it comes last.
            let name = args.args.iter().chain(&args.operands).next_back();
            let name = name.map(|name| name.to_string_lossy()).unwrap_or_default();
            Err(with_choices(cli, "log", not_found, &name))
        }
    }
}

fn print_blame(cli: &Cli, args: &BlameArgs) -> Result<Vec<u8>, Failure> {
    let limits = cli.limits();
    // The order that grep takes them in can only be meant one way.
    let mut args = args.clone();
    if let Some(name) = &args.name
        && lookup::is_name_before_file(&args.file, OsStr::new(name))
    {
        let name = args.file.to_string_lossy().into_owned();
        args.file = args.name.replace(name).unwrap_or_default().into();
    }
    let args = &args;
    let mut place = Place::parse(&places::undo_git_bash(&args.file));
    place.path = args
        .at
        .file(&place.path)
        .map_err(|error| Failure::new(Some("blame"), error))?;
    let query = blame::Query {
        place,
        name: args.name.clone(),
        line: args.line.map(NonZeroUsize::get),
    };
    let result = cli.config().map_err(NotFound::from);
    match result.and_then(|config| blame::blame(&query, &config)) {
        Ok(blame) if cli.json => Ok(json_line(&blame.to_envelope(&limits))),
        Ok(blame) => Ok(blame.to_text(&limits).into()),
        Err(not_found) => {
            let name = args.name.as_deref().unwrap_or_default();
            Err(with_choices(cli, "blame", not_found, name))
        }
    }
}

/// Symbols of a directory, or several of a file.
fn print_symbols(cli: &Cli, request: &Request) -> Result<Output, Failure> {
    let limits = cli.limits();
    let answers = cli.config();
    let answers = answers.and_then(|config| lookup::lookup(request, &config));
    let answers = answers.map_err(|error| Failure::new(Some("symbol"), error))?;
    let code = answers.missing().next().map(|one| one.error.code);
    let code = code.map_or(ExitCode::Success, ErrorCode::exit_code);
    Ok(if cli.json {
        Output {
            stdout: (answers.to_json(request, &limits) + "\n").into(),
            stderr: String::new(),
            code,
        }
    } else {
        let missing = answers.missing();
        Output {
            stderr: missing
                .map(|one| one.to_text(request, &limits))
                .chain(request.directory_note())
                .collect(),
            stdout: answers.to_text(&limits).into(),
            code,
        }
    })
}

/// Can fail with something to choose from as well.
fn print_diff(cli: &Cli, args: &DiffArgs) -> Result<Vec<u8>, Failure> {
    let limits = cli.limits();
    let result = cli.config().map_err(diff::NotFound::from);
    let result = result.and_then(|config| diff::diff(&args.query(), &config));
    match result {
        Ok(diff) if cli.json => Ok(json_line(&diff.to_envelope(&limits))),
        Ok(diff) => Ok(diff.to_text(&limits).into()),
        Err(not_found) => {
            let error = not_found.error.clone();
            let report = if cli.json {
                let envelope = not_found.to_envelope();
                envelope.map(|envelope| envelope.to_json() + "\n")
            } else {
                Some(not_found.to_text())
            };
            Err(Failure {
                report,
                ..Failure::new(Some("diff"), error)
            })
        }
    }
}

fn answer(cli: &Cli) -> Result<Vec<u8>, Error> {
    let limits = cli.limits();
    match &cli.command {
        Command::Read(_)
        | Command::Outline { .. }
        | Command::Symbol { .. }
        | Command::Diff(_)
        | Command::Log(_)
        | Command::Blame(_) => unreachable!("run() handles it"),
        Command::Search(args) => {
            let limits = Overrides {
                max_matches: args.max_matches,
                ..limits
            };
            let env = |name: &str| std::env::var_os(name);
            let config = Config::resolve(&limits, OnInvalid::Reject, env)?;
            let query = args.query()?;
            if query.listing.is_some() {
                let result = search::list(&query, args.max_matches, &config)?;
                return Ok(if cli.json {
                    json_line(&result.to_envelope(&limits))
                } else {
                    result.to_text(&limits).into()
                });
            }
            let result = search::search(&query, &config)?;
            Ok(if cli.json {
                json_line(&result.to_envelope(&limits))
            } else {
                result.to_text(&limits).into()
            })
        }
        Command::Shims { dir, check } => {
            let report = if *check {
                install::check(dir)?
            } else {
                install::install(dir)?
            };
            Ok(if cli.json {
                json_line(&Envelope::success("shims", report))
            } else {
                let state = if *check { "up to date" } else { "ready" };
                format!("{} | {state} | ard {}\n", report.dir, report.version).into()
            })
        }
        Command::Env { dir } => {
            let activation = install::activation(dir)?;
            Ok(if cli.json {
                json_line(&Envelope::success("env", activation.to_json()))
            } else {
                activation.to_shell()
            })
        }
        Command::Exec { shims, command } => {
            let (error, code) = install::exec(shims.as_deref(), &limits, command);
            report_failure(Failure::new(Some("exec"), error), cli.json);
            exit(code);
        }
        Command::Planned(args) => Err(Error::new(
            ErrorCode::Usage,
            format!("'{}' is not implemented in this build", args[0].display()),
        )),
    }
}

fn json_line<T: serde::Serialize>(envelope: &Envelope<T>) -> Vec<u8> {
    (envelope.to_json() + "\n").into()
}

enum CommandName {
    /// `None` when the arguments hold no positional.
    Known(Option<&'static str>),
    /// Neither a command nor an existing file, but close to a command.
    Mistyped(Error),
}

/// Finds the command, and turns `ard <file> ...` into `ard read <file> ...`,
/// so that both are parsed the same way. A command name always wins over a
/// file of that name.
///
/// This runs before clap because clap rejects a non-UTF-8 name in the command
/// position, and file names may be exactly that.
fn name_command(args: &mut Vec<OsString>) -> CommandName {
    let cli = Cli::command();
    let takes_value = |arg: &OsStr| {
        let name = arg.to_str().and_then(|arg| arg.strip_prefix("--"));
        name.is_some_and(|name| {
            cli.get_arguments()
                .any(|option| option.get_long() == Some(name) && option.get_action().takes_values())
        })
    };
    let mut index = 1;
    while let Some(arg) = args.get(index) {
        let is_option = arg.as_encoded_bytes().starts_with(b"-") && arg != "-" && arg != "--";
        if is_option {
            index += if takes_value(arg) { 2 } else { 1 };
            continue;
        }
        let mut names = COMMANDS.into_iter().chain(PLANNED);
        if let Some(name) = names.find(|name| arg == name) {
            return CommandName::Known(Some(name));
        }
        if let Some(error) = mistyped_command(arg) {
            return CommandName::Mistyped(error);
        }
        args.insert(index, "read".into());
        return CommandName::Known(Some("read"));
    }
    // `cargo test | ard`: no command and no file, but something to read.
    let asks_about_ard = args[1..].iter().any(|arg| {
        ["-h", "--help", "-V", "--version"]
            .iter()
            .any(|name| arg == name)
    });
    if !asks_about_ard && digest::stdin::is_fed() {
        args.insert(1, "read".into());
        args.push("-".into());
        return CommandName::Known(Some("read"));
    }
    CommandName::Known(None)
}

/// Checked before parsing: `ard outlin a.rs` would otherwise be an unexpected
/// second file.
fn mistyped_command(arg: &OsStr) -> Option<Error> {
    let name = arg.to_str()?;
    let other = habits::other_name(name).map(str::to_owned);
    let command = other.or_else(|| {
        let command = similar::closest(name, COMMANDS.into_iter().chain(PLANNED))?;
        Some(format!("ard {command}"))
    })?;
    let missing = std::fs::symlink_metadata(name).err()?;
    (missing.kind() == io::ErrorKind::NotFound).then(|| {
        Error::new(
            ErrorCode::Io,
            format!("no file or command is called '{name}'; did you mean '{command}'?"),
        )
    })
}

/// Whether `--json` was given, read from the raw arguments: usage errors must
/// be JSON too, and those come before clap can tell.
fn wants_json(args: &[OsString]) -> bool {
    let options = args.iter().skip(1).take_while(|arg| *arg != "--");
    options
        .map(OsString::as_os_str)
        .any(|arg| arg == OsStr::new("--json"))
}

/// Handles clap's early exits: `--help`, `--version` and usage errors.
fn report_parse_error(error: &clap::Error, command: Option<&'static str>, json: bool) -> ExitCode {
    let mut text = error.render().to_string();
    if command == Some("read") && text.contains("cannot be used multiple times") {
        let hint =
            "\n\n  tip: to read several places at once, use 'ard read a.rs:10-40,80-95 b.rs:5-9'";
        let end = text.find("\n\n").unwrap_or(text.len());
        text.insert_str(end, hint);
    }
    if let Some(start) = text.find("\n\n  tip: to pass '") {
        // An unknown option is seldom meant as a value.
        let end = text[start + 2..].find("\n\n");
        let end = end.map_or(text.len(), |length| start + 2 + length);
        let hint = match command {
            Some("search") => "\n\n  tip: put '--' before a pattern that starts with '-'",
            _ => "",
        };
        text.replace_range(start..end, hint);
    }
    if !error.use_stderr() {
        return emit(io::stdout(), &text, ExitCode::Success);
    }
    if !json {
        return emit(io::stderr(), &text, ExitCode::Error);
    }
    // Keep clap's explanation, drop its usage and help footers.
    let message = text.strip_prefix("error: ").unwrap_or(&text);
    let message = message.split("\n\nUsage:").next().unwrap_or(message);
    let message = message
        .split("\n\nFor more information")
        .next()
        .unwrap_or(message);
    let error = Error::new(ErrorCode::Usage, message.trim());
    report_failure(Failure::new(command, error), json)
}

fn report_failure(failure: Failure, json: bool) -> ExitCode {
    let code = failure.error.code.exit_code();
    if json {
        let envelope = || Envelope::failure(failure.command, failure.error).to_json() + "\n";
        emit(io::stdout(), failure.report.unwrap_or_else(envelope), code)
    } else {
        let message = || format!("error: {}\n", failure.error);
        emit(io::stderr(), failure.report.unwrap_or_else(message), code)
    }
}

/// Writes `text` and returns `code`. A reader that closed the pipe early has
/// what it wanted, so that is not an error; any other failed write is.
fn emit(mut stream: impl Write, text: impl AsRef<[u8]>, code: ExitCode) -> ExitCode {
    match stream
        .write_all(text.as_ref())
        .and_then(|()| stream.flush())
    {
        Ok(()) => code,
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => code,
        Err(error) => {
            // Nothing is left to try if stderr fails as well.
            let _ = writeln!(io::stderr(), "error: cannot write output: {error}");
            ExitCode::Error
        }
    }
}
