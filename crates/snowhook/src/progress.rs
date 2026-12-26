//! Prints what a hook is doing.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anstream::{eprintln, print, println};
use anstyle::{AnsiColor, Style};
use snowhook_core::config::{Hook, HookName};
use snowhook_core::runner::{Event, Outcome, Report, Status};

const GREEN: Style = AnsiColor::Green.on_default();
const RED: Style = AnsiColor::Red.on_default().bold();
const YELLOW: Style = AnsiColor::Yellow.on_default();
const DIM: Style = Style::new().dimmed();
/// How many file names a message lists before it says "and N more".
const MAX_FILES: usize = 20;

pub struct Progress {
    start: Instant,
    verbose: bool,
    name_width: usize,
    /// Commands running now, shown on one line that is replaced as they finish.
    running: Vec<String>,
    is_terminal: bool,
}

impl Progress {
    pub fn new(name: HookName, hook: &Hook, verbose: bool) -> Self {
        println!("snowhook {name}");
        Progress {
            start: Instant::now(),
            verbose,
            name_width: hook
                .commands
                .iter()
                .map(|command| command.name.chars().count())
                .max()
                .unwrap_or(0),
            running: Vec::new(),
            is_terminal: std::io::stdout().is_terminal(),
        }
    }

    pub fn on_event(&mut self, event: Event) {
        match event {
            Event::PartlyStaged {
                files,
                may_be_added,
            } => {
                let commit = if may_be_added {
                    "a command with `stages_files` may add them to the commit"
                } else {
                    "the commit will not include them"
                };
                eprintln!(
                    "{YELLOW}warning{YELLOW:#}: these files also have unstaged edits. The checks see those edits, but {commit}:"
                );
                eprintln!("{}", list(files));
            }
            Event::Started(name) => {
                self.running.push(name.to_owned());
                self.draw_running();
            }
            Event::Finished(outcome) => {
                self.clear_running();
                self.running.retain(|name| *name != outcome.name);
                self.print_outcome(outcome);
                self.draw_running();
            }
        }
    }

    pub fn finish(&self, report: &Report) {
        for outcome in &report.outcomes {
            let failure = match &outcome.status {
                Status::Failed(reason) => Some(reason),
                _ if self.verbose && !outcome.output.is_empty() => None,
                _ => continue,
            };
            match failure {
                Some(reason) => println!("\n{RED}{}{RED:#}: {reason}", outcome.name),
                None => println!("\n{}:", outcome.name),
            }
            let output = String::from_utf8_lossy(&outcome.output);
            if !output.trim().is_empty() {
                println!("{}", output.trim_end());
            }
        }
        if !report.changed_files.is_empty() {
            println!(
                "\n{RED}{}{RED:#} changed these files, so the commit was stopped:",
                "The commands"
            );
            println!("{}", list(&report.changed_files));
            println!("Look at the changes, stage them with `git add`, and commit again.");
        }
        if !report.staged_files.is_empty() {
            println!(
                "\n{RED}{}{RED:#} changed what is staged for these files, so the commit was stopped:",
                "The commands"
            );
            println!("{}", list(&report.staged_files));
            println!(
                "{}",
                if report.forgets_staged {
                    "Look at these files, stage them with `git add`, and commit again without `-a` or file names."
                } else {
                    "Look at the changes with `git diff --cached`, and commit again."
                }
            );
            println!("To let a command do this, add `stages_files = true` to it in snowhook.toml.");
        }
        let count = |wanted: fn(&Status) -> bool| {
            report
                .outcomes
                .iter()
                .filter(|outcome| wanted(&outcome.status))
                .count()
        };
        let totals: Vec<_> = [
            (
                count(|status| matches!(status, Status::Failed(_))),
                "failed",
            ),
            (
                count(|status| *status == Status::Interrupted),
                "interrupted",
            ),
            (count(|status| *status == Status::Passed), "passed"),
            (
                count(|status| matches!(status, Status::Skipped(_))),
                "skipped",
            ),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, label)| format!("{count} {label}"))
        .collect();
        println!(
            "\n{} in {}",
            totals.join(", "),
            seconds(self.start.elapsed())
        );
    }

    fn print_outcome(&self, outcome: &Outcome) {
        let width = self.name_width;
        let name = &outcome.name;
        let time = seconds(outcome.duration);
        match &outcome.status {
            Status::Passed => println!("  {GREEN}pass{GREEN:#}  {name:width$}  {DIM}{time}{DIM:#}"),
            Status::Failed(_) => println!("  {RED}FAIL{RED:#}  {name:width$}  {DIM}{time}{DIM:#}"),
            Status::Interrupted => println!("  {RED}stop{RED:#}  {name:width$}  interrupted"),
            Status::Skipped(reason) => println!("  {DIM}skip  {name:width$}  {reason}{DIM:#}"),
        }
    }

    fn draw_running(&self) {
        if self.is_terminal && !self.running.is_empty() {
            print!("  {DIM}...   {}{DIM:#}", self.running.join(", "));
            let _ = std::io::stdout().flush();
        }
    }

    fn clear_running(&self) {
        if self.is_terminal && !self.running.is_empty() {
            print!("\r\x1b[2K");
        }
    }
}

fn seconds(duration: Duration) -> String {
    format!("{:.2}s", duration.as_secs_f64())
}

fn list(files: &[PathBuf]) -> String {
    let show = |path: &PathBuf| format!("  {}", Path::new(path).display());
    let mut lines: Vec<_> = files.iter().take(MAX_FILES).map(show).collect();
    if files.len() > MAX_FILES {
        lines.push(format!("  and {} more", files.len() - MAX_FILES));
    }
    lines.join("\n")
}
