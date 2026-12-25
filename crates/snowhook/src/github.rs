//! Results as GitHub Actions shows them: annotations and a job summary.

use std::fmt::Write as _;
use std::fs::OpenOptions;
use std::io::Write as _;

use anstream::println;
use snowhook_core::{Error, Result};

use crate::pr::Part;

/// Prints one annotation for each problem, then adds to the job summary if there is one. Each
/// part has a name such as "Pull request title".
///
/// GitHub looks for commands in everything that is printed here, so text from a pull request or a
/// commit only goes inside a command, where it is escaped.
pub fn report(parts: &[(&str, &Part)]) -> Result<()> {
    let mut summary = String::from("## Snowhook\n");
    for (name, part) in parts {
        match part {
            Part::Skipped(reason) => {
                println!("{name}: not checked, because {reason}");
                let _ = writeln!(summary, "\n{name}: not checked, because {}.", plain(reason));
            }
            Part::Checked { problems, .. } if problems.is_empty() => {
                println!("{name}: ok");
                let _ = writeln!(summary, "\n{name}: ok");
            }
            Part::Checked {
                problems,
                suggestion,
            } => {
                let _ = writeln!(summary, "\n### {name}\n");
                for problem in problems {
                    println!("::error title={name}::{}", escape(&problem.message));
                    let _ = writeln!(summary, "- {}", plain(&problem.message));
                }
                if let Some(suggestion) = suggestion {
                    println!(
                        "::notice title={name}::Try this instead: {}",
                        escape(suggestion)
                    );
                    let _ = writeln!(summary, "\nTry this instead:\n\n```\n{suggestion}\n```");
                }
            }
        }
    }
    add_to_summary(&summary)
}

/// Explains why nothing could be checked, such as a mistake in the config.
pub fn report_error(error: &Error) {
    let message = error.to_string();
    println!("::error title=Snowhook::{}", escape(&message));
    if let Err(error) = add_to_summary(&format!("## Snowhook\n\n{}\n", plain(&message))) {
        println!("::error title=Snowhook::{}", escape(&error.to_string()));
    }
}

fn add_to_summary(text: &str) -> Result<()> {
    let Some(path) = std::env::var_os("GITHUB_STEP_SUMMARY").filter(|path| !path.is_empty()) else {
        return Ok(());
    };
    // Other steps may have written to the same file.
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .map_err(|error| Error::new(format!("cannot write the job summary: {error}")))
}

/// GitHub decodes `%0A` as a new line, so text from a pull request could start a new command.
fn escape(text: &str) -> String {
    text.replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

/// Markdown that shows this text as it is, on one line.
fn plain(text: &str) -> String {
    let mut plain = String::new();
    for c in text.chars() {
        match c {
            '\r' | '\n' => plain.push(' '),
            c if c.is_ascii_punctuation() => plain.extend(['\\', c]),
            c => plain.push(c),
        }
    }
    plain
}
