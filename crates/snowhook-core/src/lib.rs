//! The logic behind the `snowhook` command.

pub mod config;
mod error;
pub mod git;
pub mod install;
pub mod messages;
pub mod pr;
pub mod runner;

pub use error::{Error, Result};
