//! Core library of `ard`. The CLI is a thin layer over these modules.

pub mod blocks;
pub mod budget;
pub mod config;
pub mod content;
pub mod data;
pub mod diff;
pub mod digest;
pub mod document;
pub mod elsewhere;
pub mod encoding;
pub mod errors;
pub mod feeder;
pub mod files;
pub mod history;
pub mod language;
pub mod lookup;
#[cfg(feature = "markdown")]
pub mod markdown;
pub mod model;
pub mod names;
pub mod notes;
pub mod outline;
pub mod outlines;
pub mod overview;
pub mod places;
mod private;
pub mod query;
pub mod reader;
pub mod resume;
pub mod search;
pub mod session;
mod shell;
pub mod shim;
pub mod similar;
pub mod swift;
pub mod symbol;
pub mod syntax;
