//! The logic behind the `snowhook` command.

pub mod auto;
pub mod config;
pub mod doctor;
mod error;
pub mod git;
pub mod init;
pub mod install;
pub mod messages;
pub mod migrate;
pub mod pr;
pub mod runner;

pub use error::{Error, Result};
