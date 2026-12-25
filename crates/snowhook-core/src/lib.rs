//! The logic behind the `snowhook` command.

pub mod config;
mod error;
pub mod git;
pub mod install;
pub mod runner;

pub use error::{Error, Result};
