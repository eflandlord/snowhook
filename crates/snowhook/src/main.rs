use std::ffi::OsString;
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anstream::{eprintln, println};
use clap::builder::PossibleValuesParser;
use clap::{Parser, Subcommand};
use snowhook_core::config::{Config, HookName};
use snowhook_core::git::{self, Comments, Repo};
use snowhook_core::install::{Action, Plan, is_ci, uninstall};
use snowhook_core::messages::{above_scissors, check_commit};
use snowhook_core::runner::Run;
use snowhook_core::{Error, Result};

mod github;
mod pr;
mod progress;
mod setup;

/// A fast Git hooks manager for Rust, Python and TypeScript/JavaScript projects.
#[derive(Parser)]
#[command(version, arg_required_else_help = true)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Write a starter snowhook.toml for the tools this project uses
    Init,
    /// Install the hooks listed in snowhook.toml. Safe to run again at any time
    Install {
        /// Replace existing hooks after backing them up, and install even in CI
        #[arg(long)]
        force: bool,
    },
    /// Remove Snowhook's hooks and restore any backups
    Uninstall,
    /// Run a hook by hand
    Run {
        /// The hook to run, such as pre-commit
        #[arg(value_parser = PossibleValuesParser::new(HookName::NAMES), hide_possible_values = true)]
        hook: String,
        /// Check every tracked file, not only the ones the hook is about
        #[arg(long)]
        all_files: bool,
        /// Print the output of commands that pass, too
        #[arg(long, short)]
        verbose: bool,
        /// What Git passes to the hook
        #[arg(last = true)]
        args: Vec<OsString>,
    },
    /// Check a commit message file
    CommitMsg {
        file: PathBuf,
        /// Used by the hook script: skip the check when snowhook.toml has no [messages]
        #[arg(long, hide = true)]
        hook: bool,
        /// Used by the GitHub Action: the message is from a commit, so it has no comments, and the
        /// result becomes annotations and a job summary
        #[arg(long, hide = true)]
        github: bool,
    },
    /// Check the title and body of a pull request
    Pr(pr::Args),
    /// Find out why hooks do not run, and how to fix it
    Doctor,
    /// Move a Husky or cargo-husky setup to Snowhook. Only shows the result unless --write is given
    Migrate {
        /// Write snowhook.toml, and take the old tool out of package.json or Cargo.toml
        #[arg(long)]
        write: bool,
    },
}

fn main() -> ExitCode {
    let command = Cli::parse().command;
    let for_github = match &command {
        Command::CommitMsg { github, .. } => *github,
        Command::Pr(args) => args.for_github(),
        _ => false,
    };
    let result = match command {
        Command::Init => setup::init(),
        Command::Install { force } => install(force),
        Command::Uninstall => remove(),
        Command::Run {
            hook,
            all_files,
            verbose,
            args,
        } => run(&hook, all_files, verbose, &args),
        Command::CommitMsg { file, hook, github } => commit_msg(&file, hook, github),
        Command::Pr(args) => pr::run(&args),
        Command::Doctor => setup::doctor(),
        Command::Migrate { write } => setup::migrate(write),
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            if for_github {
                github::report_error(&error);
            } else {
                eprintln!("snowhook: {error}");
            }
            ExitCode::from(2)
        }
    }
}

fn current_dir() -> Result<PathBuf> {
    std::env::current_dir()
        .map_err(|error| Error::new(format!("cannot read the current folder: {error}")))
}

fn require_repo() -> Result<Repo> {
    Repo::discover(&current_dir()?)?.ok_or_else(|| {
        Error::new(if git::is_installed() {
            "this is not a Git repository. Run `git init` first"
        } else {
            "Git is not installed, or not on your PATH"
        })
    })
}

fn install(force: bool) -> Result<bool> {
    if is_ci() && !force {
        println!(
            "snowhook: this is CI, so no hooks were installed. Use --force to install them anyway."
        );
        return Ok(true);
    }
    let dir = current_dir()?;
    let Some(repo) = Repo::discover(&dir)? else {
        println!(
            "snowhook: this is not a Git repository, or Git is not installed, so no hooks were installed."
        );
        return Ok(true);
    };
    let config = Config::load(&repo.root)?.ok_or_else(|| {
        Error::new(format!(
            "there is no snowhook.toml in {}. Run `snowhook init` to create one.",
            repo.root.display()
        ))
    })?;
    let plan = Plan::new(&repo, &config, &dir)?;
    let mut replace = Vec::new();
    if force {
        replace.extend(plan.conflicts());
    } else if std::io::stdin().is_terminal() && std::io::stderr().is_terminal() {
        for hook in plan.conflicts() {
            if confirm(&format!(
                "{hook} already has a hook. Back it up and replace it?"
            ))? {
                replace.push(*hook);
            }
        }
    } else if !plan.conflicts().is_empty() {
        let names: Vec<_> = plan.conflicts().iter().map(|hook| hook.as_str()).collect();
        return Err(Error::new(format!(
            "these hooks were not made by Snowhook, or were edited since: {}\n\
             Nothing was changed. Run `snowhook install --force` to back them up and replace them.",
            names.join(", ")
        )));
    }
    let actions = plan.apply(|hook| replace.contains(&hook))?;
    if let Some(old) = plan.old_husky() {
        println!(
            "Git looked for hooks in {}, which Husky set. The setting, core.hooksPath, was removed.",
            old.hooks_dir.display()
        );
        if !old.forgotten.is_empty() {
            println!(
                "    snowhook.toml does not call these scripts from Husky: {}",
                old.forgotten.join(", ")
            );
        }
        for worktree in &old.worktrees {
            println!(
                "    The worktree {} still uses Husky, and its hooks do not run any more. Move it to Snowhook too.",
                worktree.display()
            );
        }
    }
    if actions.is_empty() {
        println!("snowhook.toml has no hooks, so there is nothing to install.");
    }
    for (hook, action) in &actions {
        report(*hook, action);
        if let Action::BackedUp(backup) = action {
            println!(
                "    The old hook no longer runs. To keep it, move its checks into snowhook.toml."
            );
            println!(
                "    It is saved in {}",
                plan.hooks_dir().join(backup).display()
            );
        }
    }
    Ok(true)
}

fn remove() -> Result<bool> {
    let actions = uninstall(&require_repo()?)?;
    if actions.is_empty() {
        println!("There are no Snowhook hooks to remove.");
    }
    for (hook, action) in &actions {
        report(*hook, action);
    }
    Ok(true)
}

fn report(hook: HookName, action: &Action) {
    match action {
        Action::Installed => println!("{hook}: installed"),
        Action::UpToDate => println!("{hook}: up to date"),
        Action::BackedUp(backup) => {
            println!("{hook}: installed, and the old hook was saved as {backup}")
        }
        Action::Kept => {
            println!("{hook}: kept your existing hook, so Snowhook does not run for it")
        }
        Action::NotInConfig => println!(
            "{hook}: not in snowhook.toml here, but kept for branches that have it. `snowhook uninstall` removes every hook"
        ),
        Action::Removed => println!("{hook}: removed"),
        Action::EditsSaved(copy) => {
            println!("{hook}: removed. It had been edited, so a copy was saved as {copy}")
        }
        Action::Restored(backup) => println!("{hook}: removed, and {backup} was put back"),
    }
}

fn confirm(question: &str) -> Result<bool> {
    let failed = |error: std::io::Error| Error::new(format!("cannot ask a question: {error}"));
    let mut stderr = std::io::stderr();
    write!(stderr, "{question} [y/N] ")
        .and_then(|()| stderr.flush())
        .map_err(failed)?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer).map_err(failed)?;
    Ok(matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"))
}

fn commit_msg(file: &Path, from_hook: bool, for_github: bool) -> Result<bool> {
    let repo = Repo::discover(&current_dir()?)?;
    let messages = load_config(repo.as_ref())?.and_then(|config| config.messages);
    if from_hook && messages.is_none() {
        eprintln!(
            "snowhook: there is no [messages] in snowhook.toml here, so the message check was skipped."
        );
        return Ok(true);
    }
    if from_hook && repo.as_ref().is_some_and(Repo::is_merging) {
        return Ok(true);
    }
    let mut text = read_text(file)?;
    let comment = match &repo {
        _ if for_github => None,
        Some(repo) => {
            let prefix = repo.comment_prefix();
            let comments = if from_hook {
                repo.comments()
            } else {
                Comments::Removed
            };
            if comments == Comments::KeptAboveScissors {
                text = above_scissors(&text, &prefix).to_owned();
            }
            (comments == Comments::Removed).then_some(prefix)
        }
        None => Some("#".into()),
    };
    let checked = check_commit(&text, &messages.unwrap_or_default(), comment.as_deref());
    let passed = checked.problems.is_empty();
    if for_github {
        let part = pr::Part::Checked {
            problems: checked.problems,
            suggestion: checked.suggestion,
        };
        github::report(&[("Commit message", &part)])?;
        return Ok(passed);
    }
    if passed {
        return Ok(true);
    }
    eprintln!("snowhook: the commit message needs a change:");
    for problem in &checked.problems {
        eprintln!("  - {}", problem.message);
    }
    if let Some(suggestion) = &checked.suggestion {
        eprintln!("Try this instead:\n  {suggestion}");
    }
    Ok(false)
}

fn read_text(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path)
        .map_err(|error| Error::new(format!("cannot read {}: {error}", path.display())))?;
    Ok(decode(&bytes))
}

/// Some Windows programs start their files with a byte order mark.
fn decode(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned()
}

/// The config of this repository, or of the current folder when it is not in one.
fn load_config(repo: Option<&Repo>) -> Result<Option<Config>> {
    match repo {
        Some(repo) => Config::load(&repo.root),
        None => Config::load(&current_dir()?),
    }
}

fn run(hook: &str, all_files: bool, verbose: bool, args: &[OsString]) -> Result<bool> {
    let name =
        HookName::from_name(hook).ok_or_else(|| Error::new(format!("unknown hook `{hook}`")))?;
    let dir = current_dir()?;
    let repo = match Repo::discover(&dir) {
        Ok(Some(repo)) => repo,
        _ if Repo::is_bare(&dir) => {
            eprintln!("snowhook: this repository has no working copy here, so {name} was skipped.");
            return Ok(true);
        }
        _ => require_repo()?,
    };
    let Some(config) = Config::load(&repo.root)? else {
        eprintln!("snowhook: there is no snowhook.toml here, so {name} was skipped.");
        return Ok(true);
    };
    let Some(hook) = config
        .hooks
        .get(&name)
        .filter(|hook| !hook.commands.is_empty())
    else {
        let checks_message = name == HookName::CommitMsg && config.messages.is_some();
        // Git sets this for its hooks. The hook has already checked the message then.
        if checks_message && std::env::var_os("GIT_INDEX_FILE").is_some() {
            return Ok(true);
        }
        eprintln!("snowhook: snowhook.toml has no commands for {name}, so it was skipped.");
        if checks_message {
            eprintln!("To check a message, run `snowhook commit-msg <file>`.");
        }
        return Ok(true);
    };
    let interrupted = listen_for_stop()
        .map_err(|error| Error::new(format!("cannot listen for Ctrl+C: {error}")))?;
    let stdin = read_stdin(name, args)?;
    let run = Run {
        repo: &repo,
        name,
        hook,
        args,
        stdin: stdin.as_deref(),
        all_files,
        interrupted: &interrupted,
    };
    let mut progress = progress::Progress::new(name, hook, verbose);
    let report = run.execute(|event| progress.on_event(event))?;
    progress.finish(&report);
    Ok(report.passed())
}

/// Becomes true on Ctrl+C, Ctrl+\, a closed terminal or `kill`. Commands run in their own process
/// group, so none of these would reach them if Snowhook just ended.
#[cfg(unix)]
fn listen_for_stop() -> std::io::Result<Arc<AtomicBool>> {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [SIGINT, SIGQUIT, SIGHUP, SIGTERM] {
        signal_hook::flag::register(signal, Arc::clone(&stop))?;
    }
    Ok(stop)
}

#[cfg(not(unix))]
fn listen_for_stop() -> std::result::Result<Arc<AtomicBool>, ctrlc::Error> {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    ctrlc::set_handler(move || flag.store(true, std::sync::atomic::Ordering::SeqCst))?;
    Ok(stop)
}

/// Git sends these two hooks data on stdin, and always gives them arguments as well. Without
/// arguments a person is running the hook, and waiting for stdin to end could hang.
fn read_stdin(hook: HookName, args: &[OsString]) -> Result<Option<Vec<u8>>> {
    if !matches!(hook, HookName::PrePush | HookName::PostRewrite) || args.is_empty() {
        return Ok(None);
    }
    let mut stdin = std::io::stdin();
    if stdin.is_terminal() {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    stdin
        .read_to_end(&mut bytes)
        .map_err(|error| Error::new(format!("cannot read what Git sent: {error}")))?;
    Ok(Some(bytes))
}
