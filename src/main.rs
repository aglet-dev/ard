mod shim_calls;
mod skills;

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
use clap::error::ErrorKind;
use clap::{CommandFactory, Parser};

const COMMANDS: [&str; 12] = [
    "read", "outline", "symbol", "search", "diff", "log", "blame", "shims", "exec", "env",
    "skills", "help",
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
#[command(version, arg_required_else_help = true, disable_help_subcommand = true)]
struct Cli {
    /// Print the result as one JSON object, with the next command as an argument array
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
    Read(ReadArgs),

    /// List the symbols of source files, the parts of Markdown, JSON, YAML and TOML, or the
    /// files of directories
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
    #[command(override_usage = "ard symbol [OPTIONS] [PATH] <NAME>...")]
    Symbol {
        /// Names of symbols; before them, the file or directory to look in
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
    Search(SearchArgs),

    /// Show what changed in a git or jj repository
    Diff(DiffArgs),

    /// List the commits of a repository, a file or a function
    Log(LogArgs),

    /// Show which commit last changed each line of a file
    Blame(BlameArgs),

    /// Create stand-ins for sed, cat, head, tail and grep
    Shims {
        /// Directory for the stand-ins, such as ~/.ard/shims
        dir: PathBuf,

        /// Only check that they are complete and from this version
        #[arg(long)]
        check: bool,
    },

    /// Run a command with the stand-ins active
    Exec {
        /// Directory made by 'ard shims' [env: ARD_SHIM_DIR] [default: ~/.ard/shims]
        #[arg(long, value_name = "DIR")]
        shims: Option<PathBuf>,

        /// Command and its arguments
        #[arg(last = true, required = true)]
        command: Vec<OsString>,
    },

    /// Print shell commands that activate the stand-ins for bash -c
    Env {
        /// Directory made by 'ard shims'
        dir: PathBuf,
    },

    /// Print the skill of a command, which tells an agent how to use it
    #[command(alias = "help")]
    Skills {
        /// Name of a command [default: the skill of ard as a whole]
        command: Option<String>,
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
    #[arg(short, value_name = "START", value_parser = config::parse_limit)]
    start: Option<NonZeroUsize>,

    /// Last line, included
    #[arg(short, value_name = "END", value_parser = config::parse_limit)]
    end: Option<NonZeroUsize>,

    /// Number of lines, instead of -e
    #[arg(short = 'n', value_name = "LIMIT", value_parser = config::parse_limit)]
    #[arg(conflicts_with = "end")]
    limit: Option<NonZeroUsize>,

    /// Print only line START, from column N on, without the line limit
    #[arg(long, value_name = "N", value_parser = config::parse_limit)]
    #[arg(requires = "start", conflicts_with_all = ["end", "limit"])]
    col: Option<NonZeroUsize>,

    /// Print the code only, without line numbers
    #[arg(short = 'N', long = "no-line-number")]
    no_line_numbers: bool,

    /// Take the file as a log: print its start, its end and the errors in it
    #[arg(long, conflicts_with_all = ["start", "end", "limit", "col", "raw"])]
    log: bool,

    /// Show the JSON of a notebook as it is in the file
    #[arg(long)]
    raw: bool,

    #[command(flatten)]
    at: At,
}

#[derive(clap::Args)]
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

#[derive(clap::Args)]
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
    pattern: String,

    /// Files or directories to search [default: the current directory]
    #[arg(value_name = "PATH")]
    paths: Vec<PathBuf>,

    /// List the files with a match, and no lines
    #[arg(short = 'l', long = "files-with-matches")]
    names: bool,

    /// Print the number of matching lines of each file, and no lines
    #[arg(short, long)]
    count: bool,

    /// Search only files that GLOB matches, or with '!GLOB' only others
    #[arg(short = 'g', long = "glob", value_name = "GLOB")]
    globs: Vec<String>,

    /// Print the whole function or type that each match is in
    #[arg(short = 'W', long = "function-context")]
    whole: bool,

    /// Lines of context on each side of a match [default: 0, or 3 with -W]
    #[arg(short = 'C', value_name = "N")]
    context: Option<usize>,

    /// Ignore case
    #[arg(short)]
    ignore_case: bool,

    /// Take PATTERN as plain text
    #[arg(short = 'F')]
    fixed: bool,

    /// Matching lines to print, over all files [env: ARD_MAX_MATCHES] [default: 20]; with -l
    /// and -c, files [default: all]
    #[arg(short, value_name = "MAX", value_parser = config::parse_limit)]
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
        if self.count {
            Some(Listing::Counts)
        } else {
            self.names.then_some(Listing::Names)
        }
    }
}

impl ReadArgs {
    /// The lines given by options, which hold for every file.
    fn selection(&self) -> Selection {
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
        if self.start.or(self.end).or(self.limit).is_none() {
            return Ok(places);
        }
        match self.selection() {
            Selection::Lines { start, end } => places::apply(&mut places, Span { start, end })?,
            _ if places.len() == 1 && places[0].spans.is_empty() => {}
            _ => {
                return Err(Error::new(
                    ErrorCode::Usage,
                    "--col reads one line of one file, given with -s",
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
        return match (request.file(), &request.names[..]) {
            (Some(file), [symbol]) => print_symbol(cli, file, symbol, *line).map(Output::from),
            _ => print_symbols(cli, &request),
        };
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
        None if args.start.or(args.end).or(args.limit).is_some() => {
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
            stderr: missing.map(|one| one.to_text(request, &limits)).collect(),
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
            if args.paths.iter().any(|path| path == Path::new("-")) {
                return Err(Error::new(
                    ErrorCode::Usage,
                    "standard input cannot be searched; use './-' for a file called '-'",
                ));
            }
            let query = Query {
                pattern: args.pattern.clone(),
                paths: args.paths.clone(),
                globs: Globs::new(args.globs.clone())?,
                listing: args.listing(),
                context: args
                    .context
                    .unwrap_or_else(|| Query::default_context(args.whole)),
                whole: args.whole,
                ignore_case: args.ignore_case,
                fixed: args.fixed,
                skip: args.skip,
                no_ignore: args.no_ignore,
                hidden: args.hidden,
            };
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
        Command::Skills { command } => {
            let skill = skills::find(command.as_deref())?;
            Ok(if cli.json {
                json_line(&Envelope::success("skills", skill))
            } else {
                skill.text.into()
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
    let command = similar::closest(name, COMMANDS.into_iter().chain(PLANNED))?;
    let missing = std::fs::symlink_metadata(name).err()?;
    (missing.kind() == io::ErrorKind::NotFound).then(|| {
        Error::new(
            ErrorCode::Io,
            format!("no file or command is called '{name}'; did you mean 'ard {command}'?"),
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

/// Whether an option was refused that chooses files in grep or ripgrep.
fn is_filter_of_grep(message: &str) -> bool {
    let options = [
        "--include",
        "--exclude",
        "--exclude-dir",
        "--type",
        "--iglob",
        "-t",
    ];
    let is_refused =
        |name: &&str| message.starts_with(&format!("error: unexpected argument '{name}'"));
    options.iter().any(is_refused)
}

/// Handles clap's early exits: `--help`, `--version` and usage errors.
fn report_parse_error(error: &clap::Error, command: Option<&'static str>, json: bool) -> ExitCode {
    match error.kind() {
        ErrorKind::DisplayHelp => {
            return emit(io::stdout(), skills::of(command).text, ExitCode::Success);
        }
        // `ard` alone.
        ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand if !json => {
            return emit(io::stderr(), skills::of(command).text, ExitCode::Error);
        }
        _ => {}
    }
    let mut text = error.render().to_string();
    if command == Some("read") && text.contains("cannot be used multiple times") {
        let hint =
            "\n\n  tip: to read several places at once, use 'ard read a.rs:10-40,80-95 b.rs:5-9'";
        let end = text.find("\n\n").unwrap_or(text.len());
        text.insert_str(end, hint);
    }
    if command == Some("search") && is_filter_of_grep(&text) {
        // Replaces advice to search for the option as text.
        let start = text.find("\n\n").unwrap_or(text.len());
        let end = text.find("\n\nUsage:").unwrap_or(text.len());
        let hint = "\n\n  tip: to search only some files, use -g '*.rs', and -g '!tests' to leave some out";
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
