//! Core library of `ard`. The CLI is a thin layer over these modules.

pub mod blocks;
pub mod budget;
pub mod config;
pub mod content;
pub mod diff;
pub mod document;
pub mod encoding;
pub mod errors;
pub mod history;
pub mod language;
#[cfg(feature = "markdown")]
pub mod markdown;
pub mod model;
pub mod outline;
pub mod places;
pub mod query;
pub mod reader;
pub mod resume;
pub mod search;
pub mod shim;
pub mod similar;
pub mod swift;
pub mod symbol;
pub mod syntax;
