//! Results as GitHub Actions shows them: annotations and a job summary.

use std::fmt::Write as _;
use std::fs::OpenOptions;
use std::io::Write as _;

use anstream::println;
use snowhook_core::{Error, Result};

use crate::pr::Part;

/// Prints one annotation for each problem, then adds to the job summary if there is one.
pub fn report(parts: &[(&str, &Part)]) -> Result<()> {
    let mut summary = String::from("## Snowhook\n");
    for (name, part) in parts {
        let name = format!("Pull request {name}");
        match part {
            Part::Skipped(reason) => {
                println!("{name}: not checked, because {reason}");
                let _ = writeln!(
                    summary,
                    "\nThe {} was not checked, because {reason}.",
                    lower(&name)
                );
            }
            Part::Checked { problems, .. } if problems.is_empty() => {
                println!("{name}: ok");
                let _ = writeln!(summary, "\nThe {} passed.", lower(&name));
            }
            Part::Checked {
                problems,
                suggestion,
            } => {
                let _ = writeln!(summary, "\n### {name}\n");
                for problem in problems {
                    println!("::error title={name}::{}", escape(&problem.message));
                    let _ = writeln!(summary, "- {}", problem.message);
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
    let Some(path) = std::env::var_os("GITHUB_STEP_SUMMARY").filter(|path| !path.is_empty()) else {
        return Ok(());
    };
    // Other steps may have written to the same file.
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut file| file.write_all(summary.as_bytes()))
        .map_err(|error| Error::new(format!("cannot write the job summary: {error}")))
}

fn lower(name: &str) -> String {
    name.replacen('P', "p", 1)
}

/// GitHub decodes `%0A` as a new line, so text from a pull request could start a new command.
fn escape(text: &str) -> String {
    text.replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}
