//! The help of `ard`. It is read by agents, so it has the form of an Agent
//! Skill (<https://agentskills.io/specification>): one for the program and one
//! for each command. The options come from their definition.

use ard::model::{Error, ErrorCode};
use ard::similar;
use clap::{Arg, Command, CommandFactory};
use serde::Serialize;

use crate::{Cli, PLANNED};

/// The skill of the program comes first.
const SKILLS: [(&str, &str); 14] = [
    ("ard", include_str!("skills/ard.md")),
    ("read", include_str!("skills/read.md")),
    ("outline", include_str!("skills/outline.md")),
    ("symbol", include_str!("skills/symbol.md")),
    ("search", include_str!("skills/search.md")),
    ("diff", include_str!("skills/diff.md")),
    ("log", include_str!("skills/log.md")),
    ("blame", include_str!("skills/blame.md")),
    ("note", include_str!("skills/note.md")),
    ("bind", include_str!("skills/bind.md")),
    ("unbind", include_str!("skills/unbind.md")),
    ("shims", include_str!("skills/shims.md")),
    ("exec", include_str!("skills/exec.md")),
    ("env", include_str!("skills/env.md")),
];

/// Stands in each of these files where the options belong.
const OPTIONS: &str = "{{options}}";

#[derive(Serialize)]
pub struct Skill {
    /// The command, or `ard`.
    pub topic: &'static str,
    /// A whole `SKILL.md`.
    pub text: String,
}

/// The skill of a command. That of the program also covers `ard skills`.
pub fn of(command: Option<&str>) -> Skill {
    let known = SKILLS.iter().find(|(topic, _)| Some(*topic) == command);
    let (topic, text) = *known.unwrap_or(&SKILLS[0]);
    Skill {
        topic,
        text: text.replace(OPTIONS, &options(topic)),
    }
}

/// The skill that someone asked for by the name of a command.
pub fn find(command: Option<&str>) -> Result<Skill, Error> {
    let topics = || SKILLS.iter().map(|(topic, _)| *topic);
    let Some(name) = command else {
        return Ok(of(None));
    };
    if topics()
        .chain(["skills", "help"])
        .any(|topic| topic == name)
    {
        return Ok(of(command));
    }
    let message = if PLANNED.contains(&name) {
        format!("'{name}' is not implemented in this build")
    } else if let Some(topic) = similar::closest(name, topics()) {
        format!("no command is called '{name}'; did you mean 'ard skills {topic}'?")
    } else {
        let topics: Vec<&str> = topics().skip(1).collect();
        let topics = topics.join(", ");
        format!("no command is called '{name}'; there are skills for {topics}")
    };
    Err(Error::new(ErrorCode::Usage, message))
}

/// The call, and a line for each argument and option.
fn options(topic: &str) -> String {
    let mut cli = Cli::command();
    cli.build();
    let command = cli.find_subcommand_mut(topic);
    let mut command = command.cloned().unwrap_or(cli);
    let is_global = |arg: &&Arg| arg.is_global_set();
    let mut lines = Vec::new();
    if topic != "ard" {
        // Commands of this command.
        for inner in command.get_subcommands_mut() {
            lines.extend([usage(inner), String::new()]);
            let own = listed(inner).filter(|arg| !is_global(arg));
            lines.extend(own.map(line).chain([String::new()]));
        }
    }
    if lines.is_empty() {
        lines.extend([usage(&mut command), String::new()]);
    } else {
        lines.extend(["Options of all of these:".to_owned(), String::new()]);
    }
    let (own, global): (Vec<&Arg>, Vec<&Arg>) = listed(&command).partition(|arg| !is_global(arg));
    lines.extend(own.into_iter().chain(global).map(line));
    lines.join("\n")
}

fn usage(command: &mut Command) -> String {
    let usage = command.render_usage().to_string();
    let usage = usage.trim_start_matches("Usage: ").lines().map(str::trim);
    let usage: Vec<String> = usage.map(|form| format!("`{form}`")).collect();
    format!("Usage: {}", usage.join(" or "))
}

fn listed(command: &Command) -> impl Iterator<Item = &Arg> {
    let is_listed =
        |arg: &&Arg| !arg.is_hide_set() && arg.get_id() != "help" && arg.get_id() != "version";
    command.get_arguments().filter(is_listed)
}

/// As in "- `-C N`: Lines of context on each side of a match".
fn line(arg: &Arg) -> String {
    let value = arg.get_value_names().map(|names| names.join(" "));
    let takes_value = arg.get_action().takes_values();
    let value = value.filter(|_| takes_value).unwrap_or_default();
    let short = arg.get_short_and_visible_aliases().unwrap_or_default();
    let long = arg.get_long_and_visible_aliases().unwrap_or_default();
    let short = short.into_iter().map(|name| format!("-{name}"));
    let long = long.into_iter().map(|name| format!("--{name}"));
    let mut names: Vec<String> = short.chain(long).collect();
    if names.is_empty() {
        names.push(value);
    } else if !value.is_empty() {
        for name in &mut names {
            *name = format!("{name} {value}");
        }
    }
    let names: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
    let help = arg.get_long_help().or(arg.get_help());
    let help = help.map(ToString::to_string).unwrap_or_default();
    let help: Vec<&str> = help.split_whitespace().collect();
    format!("- {}: {}", names.join(", "), help.join(" "))
}
