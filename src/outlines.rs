//! Outlines of several files and directories within one budget.

use std::ffi::OsString;
use std::fmt::Write;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::budget::Budget;
use crate::config::{Config, Overrides};
use crate::files::Filter;
use crate::model::{Envelope, Error};
use crate::outline::{Listing, OutlineData, outline_within};
use crate::overview::{Overview, OverviewData, overview};
use crate::reader::on_one_line;
use crate::resume::{command_line, json_args, operand, push_limits};

/// More paths than this are not printed as a command.
const MAX_NEXT_PATHS: usize = 10;
/// A directory is not started with less than this, unless nothing was shown
/// before.
const MIN_FOR_DIRECTORY: usize = 500;

#[derive(Debug, Clone, Default)]
pub struct Request {
    /// The current directory if empty.
    pub paths: Vec<PathBuf>,
    /// Symbols of the first file, or lines of the first directory, to leave out.
    pub skip: usize,
    /// For directories.
    pub filter: Filter,
}

#[derive(Debug)]
enum Outcome {
    File(Box<Listing>),
    Directory(Box<Overview>),
    Failed(Error),
    /// The budget was spent before.
    NotReached,
}

#[derive(Debug)]
pub struct Outlines {
    outcomes: Vec<(PathBuf, Outcome)>,
    request: Request,
}

/// The `data` object of `ard outline --json` for more than one path.
#[derive(Debug, Serialize)]
pub struct OutlinesData<'a> {
    pub outlines: Vec<OneData<'a>>,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum OneData<'a> {
    File(&'a OutlineData),
    Directory(&'a OverviewData),
    Failed { path: String, error: &'a Error },
    NotReached { path: String, skipped: bool },
}

/// Outlines the paths in this order until the budget is spent. One that fails
/// does not keep the others from being shown.
pub fn outlines(request: &Request, config: &Config) -> Outlines {
    let current = [PathBuf::from(".")];
    let paths = match &request.paths[..] {
        [] => &current,
        paths => paths,
    };
    let mut budget = Budget::new(config);
    let mut is_full = false;
    let mut outcomes = Vec::new();
    for (index, path) in paths.iter().enumerate() {
        let skip = if index == 0 { request.skip } else { 0 };
        let outcome = if is_full {
            Outcome::NotReached
        } else if path.is_dir() {
            let left = config.max_chars.get().saturating_sub(budget.used());
            if budget.used() > 0 && left < MIN_FOR_DIRECTORY {
                Outcome::NotReached
            } else {
                // An overview takes all it gets, so directories share evenly.
                let directories = paths[index..].iter().filter(|path| path.is_dir());
                let share = left / directories.count();
                let config = Config {
                    max_chars: NonZeroUsize::new(share).unwrap_or(NonZeroUsize::MIN),
                    ..config.clone()
                };
                match overview(path, skip, request.filter, &config) {
                    Ok(overview) => {
                        budget.spend(overview.chars());
                        Outcome::Directory(Box::new(overview))
                    }
                    Err(error) => Outcome::Failed(error),
                }
            }
        } else {
            match outline_within(path, skip, &mut budget, config) {
                Ok(listing) if listing.data.symbols.is_empty() && listing.next_skip().is_some() => {
                    Outcome::NotReached
                }
                Ok(listing) => Outcome::File(Box::new(listing)),
                Err(error) => Outcome::Failed(error),
            }
        };
        is_full = matches!(outcome, Outcome::NotReached) || outcome.next_skip().is_some();
        outcomes.push((path.clone(), outcome));
    }
    Outlines {
        outcomes,
        request: request.clone(),
    }
}

impl Outcome {
    fn next_skip(&self) -> Option<usize> {
        match self {
            Self::File(listing) => listing.next_skip(),
            Self::Directory(overview) => overview.next_skip,
            Self::Failed(_) | Self::NotReached => None,
        }
    }
}

impl Outlines {
    /// Text output: each outline with its header, then the command for what
    /// was not reached.
    pub fn to_text(&self, limits: &Overrides) -> String {
        let mut out = String::new();
        if let [(path, outcome)] = &self.outcomes[..] {
            match outcome {
                Outcome::File(listing) => return listing.to_text(path, limits),
                Outcome::Directory(overview) => return overview.to_text(path, limits),
                _ => return out,
            }
        }
        for (path, outcome) in &self.outcomes {
            match outcome {
                Outcome::File(listing) => out += &listing.section(path, limits),
                Outcome::Directory(overview) => out += &overview.section(path),
                Outcome::Failed(_) | Outcome::NotReached => {}
            }
        }
        let rest = self.rest();
        let (next, later) = rest.split_at(rest.len().min(MAX_NEXT_PATHS));
        if let Some(args) = self.next(next, limits)
            && let Some(command) = command_line(&args)
        {
            let _ = writeln!(out, "next: {command}");
        }
        if let Some(path) = later.first() {
            let path = on_one_line(&path.to_string_lossy());
            let _ = writeln!(out, "then: {} more, from {path} on", later.len());
        }
        out
    }

    /// What is left to show: the last one that was started, if it was cut, and
    /// all after it.
    fn rest(&self) -> Vec<&Path> {
        let is_left = |outcome: &Outcome| {
            outcome.next_skip().is_some() || matches!(outcome, Outcome::NotReached)
        };
        let left = self.outcomes.iter().filter(|(_, outcome)| is_left(outcome));
        left.map(|(path, _)| path.as_path()).collect()
    }

    fn next(&self, paths: &[&Path], limits: &Overrides) -> Option<Vec<OsString>> {
        if paths.is_empty() {
            return None;
        }
        let mut args: Vec<OsString> = vec!["ard".into(), "outline".into()];
        args.extend(paths.iter().map(|path| operand(path)));
        args.extend(self.request.filter.options().map(OsString::from));
        push_limits(&mut args, limits);
        let skip = self.outcomes.iter().find_map(|(_, one)| one.next_skip());
        if let Some(skip) = skip {
            args.extend(["--skip".into(), skip.to_string().into()]);
        }
        Some(args)
    }

    pub fn errors(&self) -> impl Iterator<Item = &Error> {
        self.outcomes
            .iter()
            .filter_map(|(_, outcome)| match outcome {
                Outcome::Failed(error) => Some(error),
                _ => None,
            })
    }

    pub fn is_single(&self) -> bool {
        self.outcomes.len() == 1
    }

    pub fn to_json(&self, limits: &Overrides) -> String {
        if let [(path, outcome)] = &self.outcomes[..] {
            match outcome {
                Outcome::File(listing) => return listing.to_envelope(path, limits).to_json(),
                Outcome::Directory(overview) => {
                    return overview.to_envelope(path, limits).to_json();
                }
                Outcome::Failed(error) => {
                    return Envelope::failure(Some("outline"), error.clone()).to_json();
                }
                Outcome::NotReached => {}
            }
        }
        let outlines = self.outcomes.iter().map(|(path, outcome)| {
            let path = path.to_string_lossy().into_owned();
            match outcome {
                Outcome::File(listing) => OneData::File(&listing.data),
                Outcome::Directory(overview) => OneData::Directory(&overview.data),
                Outcome::Failed(error) => OneData::Failed { path, error },
                Outcome::NotReached => OneData::NotReached {
                    path,
                    skipped: true,
                },
            }
        });
        let data = OutlinesData {
            outlines: outlines.collect(),
        };
        let envelope = if self.errors().next().is_some() {
            Envelope::partly_failed("outline", data)
        } else {
            Envelope::success("outline", data)
        };
        match self.next(&self.rest(), limits) {
            Some(args) => envelope.truncated(json_args(&args)),
            None => envelope,
        }
        .to_json()
    }
}
