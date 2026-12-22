//! Runs the binary as a stand-in for a system command, and answers the scripts
//! of a shim directory.

use std::ffi::{OsStr, OsString};
use std::io;

use ard::config::{Config, OnInvalid, Overrides};
use ard::model::ExitCode;
use ard::shim::{self, Call, Decision, fallback, grep, stdout_id};

use crate::emit;

/// Exit codes that tell git_bash_shim.sh to run the system command, and how.
const ANSWER_HAND_OVER: i32 = 10;
const ANSWER_LIMIT: i32 = 20;

/// Exit code of a program that ended because nobody reads its output.
const BROKEN_PIPE: i32 = 128 + 13;

/// Runs the binary as one of the commands it stands in for.
pub fn run_shim(name: &'static str, args: &[OsString]) -> i32 {
    let call = Call::new(name, args[1..].to_vec());
    match shim::decide(&call) {
        Decision::LimitGrep(handling, config) => match grep::run(args, handling, &config) {
            Ok(code) => code,
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => BROKEN_PIPE,
            Err(error) => fail(&error, 2),
        },
        Decision::HandOver => {
            let (message, code) = fallback::hand_over(name, args);
            fail(&message, code)
        }
        decision => print_answer(decision).unwrap_or(2),
    }
}

/// Prints the answer of a shim and returns its exit code, or `None` if the
/// system command has to give it.
fn print_answer(decision: Decision) -> Option<i32> {
    match decision {
        Decision::Print(text) => Some(emit(io::stdout(), text, ExitCode::Success) as i32),
        Decision::Refuse(error) => Some(fail(&error, error.code.exit_code() as i32)),
        Decision::HandOver | Decision::LimitGrep(..) => None,
    }
}

fn fail(message: &dyn std::fmt::Display, code: i32) -> i32 {
    emit(io::stderr(), format!("error: {message}\n"), ExitCode::Error);
    code
}

/// What the scripts of a shim directory ask for.
pub fn run_internal(args: &[OsString]) -> i32 {
    let words: Vec<&str> = args.iter().map(|arg| arg.to_str().unwrap_or("")).collect();
    match words[..] {
        // The value of ARD_STDOUT_ID for an entry point with this standard
        // input: bash cannot pass other descriptors on in Windows.
        ["stdin-id", process] => {
            let record = shim::sys::stream_identity(0)
                .zip(process.parse().ok())
                .map(|(identity, process)| stdout_id::record(identity, process));
            record.map_or(1, |record| {
                emit(io::stdout(), record, ExitCode::Success) as i32
            })
        }
        // Answers the call or tells the script how to run the system command:
        // see git_bash_shim.sh.
        ["answer", name, ..] => {
            let Some(name) = shim::invoked_as(OsStr::new(name)) else {
                return ANSWER_HAND_OVER;
            };
            let (raw, paths): (Vec<_>, Vec<_>) = args[2..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|[raw, path]| (raw, path))
                .unzip();
            let raw = raw.into_iter().map(|arg| {
                let arg = arg.to_str()?.strip_prefix("--raw=")?;
                Some(OsString::from(arg))
            });
            let Some(raw) = raw.collect() else {
                return ANSWER_HAND_OVER;
            };
            let call = Call {
                name,
                args: raw,
                paths: paths.into_iter().cloned().collect(),
            };
            match shim::decide(&call) {
                Decision::LimitGrep(handling, _) => ANSWER_LIMIT + handling.to_bits(),
                decision => print_answer(decision).unwrap_or(ANSWER_HAND_OVER),
            }
        }
        // Between grep and standard output. 0 means that grep's exit code no
        // longer matters, 1 that it does.
        ["limit", answer] => {
            let bits = answer.parse().unwrap_or(ANSWER_LIMIT) - ANSWER_LIMIT;
            let env = |name: &str| std::env::var_os(name);
            let config = Config::resolve(&Overrides::default(), OnInvalid::UseDefault, env);
            let Ok(config) = config else { return 1 };
            let handling = grep::Handling::from_bits(bits);
            match grep::limit(&mut io::stdin(), io::stdout(), handling, &config) {
                Ok(true) => 0,
                _ => 1,
            }
        }
        _ => fail(&"this is only for the files that 'ard shims' creates", 2),
    }
}
