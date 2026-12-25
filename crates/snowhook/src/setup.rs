//! The `init`, `doctor` and `migrate` commands.

use std::fs::OpenOptions;
use std::io::Write as _;

use anstream::println;
use anstyle::{AnsiColor, Style};
use snowhook_core::config::FILE_NAME;
use snowhook_core::doctor::{Level, diagnose};
use snowhook_core::git::Repo;
use snowhook_core::init::starter_config;
use snowhook_core::migrate::{from_cargo_husky, uses_cargo_husky};
use snowhook_core::{Error, Result};

pub fn init() -> Result<bool> {
    let repo = crate::require_repo()?;
    let config = starter_config(&repo)?;
    write_config(&repo, &config)?;
    println!("Wrote {}:\n", repo.root.join(FILE_NAME).display());
    println!("{}", indent(&config));
    println!("Change it as you like, then run `snowhook install`.");
    if uses_cargo_husky(&repo).unwrap_or(false) {
        println!(
            "To carry over the hooks from cargo-husky instead, delete this file and run `snowhook migrate`."
        );
    }
    if repo.root.join("package.json").exists() {
        println!(
            "To install the hooks for everyone, add \"prepare\": \"snowhook install\" to the scripts in package.json."
        );
    }
    Ok(true)
}

pub fn migrate(write: bool) -> Result<bool> {
    let repo = crate::require_repo()?;
    let migration = from_cargo_husky(&repo)?;
    if write {
        write_config(&repo, &migration.config)?;
        println!("Wrote {}:\n", repo.root.join(FILE_NAME).display());
    } else {
        println!("This would be the new {FILE_NAME}:\n");
    }
    println!("{}", indent(&migration.config));
    for note in &migration.notes {
        println!("Note: {note}.");
    }
    if !write {
        println!("Nothing was changed. Run `snowhook migrate --write` to write it.");
        return Ok(true);
    }
    println!("Two steps are left:");
    println!("  1. Remove cargo-husky, or it will install its own hooks again:");
    for (file, line) in &migration.mentions {
        println!("       {}:{line}", file.display());
    }
    println!("  2. Run `snowhook install --force`. It backs up the hooks from cargo-husky.");
    Ok(true)
}

/// Never replaces a file, even one that appeared a moment ago.
fn write_config(repo: &Repo, config: &str) -> Result<()> {
    let path = repo.root.join(FILE_NAME);
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .and_then(|mut file| file.write_all(config.as_bytes()))
        .map_err(|error| Error::new(format!("cannot write {}: {error}", path.display())))
}

fn indent(text: &str) -> String {
    text.lines()
        .map(|line| {
            if line.is_empty() {
                "\n".into()
            } else {
                format!("    {line}\n")
            }
        })
        .collect()
}

pub fn doctor() -> Result<bool> {
    let repo = crate::require_repo()?;
    let findings = diagnose(&repo, &crate::current_dir()?, env!("CARGO_PKG_VERSION"))?;
    for finding in &findings {
        let (label, color) = match finding.level {
            Level::Good => ("ok", AnsiColor::Green),
            Level::Note => ("note", AnsiColor::Yellow),
            Level::Problem => ("problem", AnsiColor::Red),
        };
        let style = Style::new().fg_color(Some(color.into()));
        println!(
            "{style}{label:>7}{style:#}  {}",
            finding.message.replace('\n', "\n         ")
        );
        if let Some(fix) = &finding.fix {
            println!("         {fix}");
        }
    }
    let problems = findings
        .iter()
        .filter(|finding| finding.level == Level::Problem)
        .count();
    match problems {
        0 => println!("\nNo problems found."),
        1 => println!("\n1 problem found."),
        _ => println!("\n{problems} problems found."),
    }
    Ok(problems == 0)
}
