use std::ffi::{OsStr, OsString};
use std::io::{self, Write};
use std::num::NonZeroUsize;

use ard::config::{self, Config, OnInvalid, Overrides};
use ard::model::{Envelope, Error, ErrorCode, ExitCode};
use clap::{CommandFactory, Parser};

/// Commands of the 1.0 interface that this build does not implement yet.
/// Each one moves to a variant of `Command` when it is written.
const PLANNED: [&str; 10] = [
    "read", "outline", "symbol", "search", "batch", "pack", "mcp", "shims", "exec", "env",
];

/// Read code within a fixed character budget.
#[derive(Parser)]
#[command(version, arg_required_else_help = true)]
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
    #[command(external_subcommand)]
    Planned(Vec<OsString>),
}

struct Failure {
    command: Option<&'static str>,
    error: Error,
}

fn main() -> std::process::ExitCode {
    let args = expand_shorthand(std::env::args_os().collect());
    let json = wants_json(&args);
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(error) => return report_parse_error(&error, json).into(),
    };
    let code = match run(&cli) {
        Ok(output) => emit(io::stdout(), &output, ExitCode::Success),
        Err(failure) => report_failure(failure, json),
    };
    code.into()
}

fn run(cli: &Cli) -> Result<String, Failure> {
    let Command::Planned(args) = &cli.command;
    let command = PLANNED.into_iter().find(|name| args[0] == *name);

    let overrides = Overrides {
        max_chars: cli.max_chars,
        max_line_len: cli.max_line_len,
        max_matches: None,
    };
    Config::resolve(&overrides, OnInvalid::Reject, |name| std::env::var_os(name))
        .map_err(|error| Failure { command, error })?;

    Err(Failure {
        command,
        error: Error::new(
            ErrorCode::Usage,
            format!("'{}' is not implemented in this build", args[0].display()),
        ),
    })
}

/// Turns `ard <file> ...` into `ard read <file> ...`, so that both are parsed
/// the same way. A command name always wins over a file of that name.
///
/// This runs before clap because clap rejects a non-UTF-8 name in the command
/// position, and file names may be exactly that.
fn expand_shorthand(mut args: Vec<OsString>) -> Vec<OsString> {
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
        if !is_option {
            if !PLANNED.iter().any(|name| arg == name) {
                args.insert(index, "read".into());
            }
            break;
        }
        index += if takes_value(arg) { 2 } else { 1 };
    }
    args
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
fn report_parse_error(error: &clap::Error, json: bool) -> ExitCode {
    let text = error.render().to_string();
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
    report_failure(
        Failure {
            command: None,
            error: Error::new(ErrorCode::Usage, message.trim()),
        },
        json,
    )
}

fn report_failure(failure: Failure, json: bool) -> ExitCode {
    let code = failure.error.code.exit_code();
    if json {
        let output = Envelope::failure(failure.command, failure.error).to_json();
        emit(io::stdout(), &format!("{output}\n"), code)
    } else {
        emit(io::stderr(), &format!("error: {}\n", failure.error), code)
    }
}

/// Writes `text` and returns `code`. A reader that closed the pipe early has
/// what it wanted, so that is not an error; any other failed write is.
fn emit(mut stream: impl Write, text: &str, code: ExitCode) -> ExitCode {
    match stream
        .write_all(text.as_bytes())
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
