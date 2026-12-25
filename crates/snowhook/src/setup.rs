//! The `init`, `doctor` and `migrate` commands.

use anstream::println;
use anstyle::{AnsiColor, Style};
use snowhook_core::Result;
use snowhook_core::config::FILE_NAME;
use snowhook_core::doctor::{Level, diagnose};
use snowhook_core::init::starter_config;
use snowhook_core::migrate::{Migration, old_tools, write_config};

pub fn init() -> Result<bool> {
    let repo = crate::require_repo()?;
    let config = starter_config(&repo)?;
    write_config(&repo, &config)?;
    println!("Wrote {}:\n", repo.root.join(FILE_NAME).display());
    println!("{}", indent(&config));
    println!("Change it as you like, then run `snowhook install`.");
    let old = old_tools(&repo).unwrap_or_default();
    if !old.is_empty() {
        println!(
            "To carry over the hooks from {} instead, delete this file and run `snowhook migrate`.",
            old.join(" and ")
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
    let migration = Migration::plan(&repo)?;
    if write {
        migration.write(&repo)?;
        println!("Wrote {}:\n", repo.root.join(FILE_NAME).display());
    } else {
        println!("This would be the new {FILE_NAME}:\n");
    }
    println!("{}", indent(&migration.config));
    if !migration.edits.is_empty() {
        println!(
            "{}",
            if write {
                "These lines were changed too:"
            } else {
                "These lines would change too:"
            }
        );
        for change in migration.edits.iter().flat_map(|edit| &edit.changes) {
            println!("  {change}");
        }
        println!();
    }
    for note in &migration.notes {
        println!("Note: {note}.");
    }
    if !write {
        println!("Nothing was changed. Run `snowhook migrate --write` to do all of this.");
        return Ok(true);
    }
    let mut steps = migration.steps;
    if !steps.iter().any(|step| step.contains("snowhook install")) {
        steps
            .push("Run `snowhook install --force`. It backs up the hooks from cargo-husky.".into());
    }
    println!("What is left to do:");
    for (index, step) in steps.iter().enumerate() {
        println!("  {}. {step}", index + 1);
    }
    Ok(true)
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
