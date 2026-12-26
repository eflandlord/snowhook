//! Finds out why hooks do not run, or do not run the way someone expects.

use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::config::{Config, FILE_NAME};
use crate::error::Result;
use crate::git::Repo;
use crate::install::{Flaw, NoProgram, Plan};
use crate::{migrate, runner};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Good,
    /// Worth knowing, but nothing is broken.
    Note,
    Problem,
}

#[derive(Debug)]
pub struct Finding {
    pub level: Level,
    pub message: String,
    /// What to do about it.
    pub fix: Option<String>,
}

/// `dir` is the folder the person is in, and `version` that of the running program.
pub fn diagnose(repo: &Repo, dir: &Path, version: &str) -> Result<Vec<Finding>> {
    let mut doctor = Doctor::default();
    if std::env::var_os("SNOWHOOK").is_some_and(|value| value == "0") {
        doctor.note(
            "SNOWHOOK=0 is set here, so every hook is skipped",
            Some("Remove it from your environment to run hooks again."),
        );
    }
    for tool in migrate::old_tools(repo).unwrap_or_default() {
        doctor.note(
            format!("this project still depends on {tool}, which installs hooks of its own"),
            Some("Run `snowhook migrate` to see how to move its hooks to Snowhook."),
        );
    }
    let config = match Config::load(&repo.root) {
        Ok(Some(config)) => config,
        Ok(None) => {
            let message = format!("there is no {FILE_NAME} in {}", repo.root.display());
            doctor.problem(message, "Run `snowhook init` to create one.");
            return Ok(doctor.findings);
        }
        Err(error) => {
            doctor.problem(
                error.to_string(),
                "Correct that line. Until then every hook fails.",
            );
            return Ok(doctor.findings);
        }
    };
    doctor.good(format!("{FILE_NAME} is valid"));

    match Plan::new(repo, &config, dir) {
        Ok(plan) => {
            doctor.check_hooks(&plan)?;
            doctor.check_program(&plan, version)?;
        }
        Err(error) => doctor.add(Level::Problem, error.to_string(), None),
    }
    doctor.check_commands(repo, &config);
    if config.messages.is_some() || config.pr.body.enabled {
        doctor.check_squash_settings(repo);
    }
    Ok(doctor.findings)
}

#[derive(Default)]
struct Doctor {
    findings: Vec<Finding>,
}

impl Doctor {
    fn add(&mut self, level: Level, message: impl Into<String>, fix: Option<&str>) {
        self.findings.push(Finding {
            level,
            message: message.into(),
            fix: fix.map(str::to_owned),
        });
    }

    fn good(&mut self, message: impl Into<String>) {
        self.add(Level::Good, message, None);
    }

    fn note(&mut self, message: impl Into<String>, fix: Option<&str>) {
        self.add(Level::Note, message, fix);
    }

    fn problem(&mut self, message: impl Into<String>, fix: &str) {
        self.add(Level::Problem, message, Some(fix));
    }

    fn check_hooks(&mut self, plan: &Plan) -> Result<()> {
        if let Some(old) = plan.old_husky() {
            let message = format!(
                "Git still looks for hooks in {}, which Husky set, so Snowhook does not run",
                old.hooks_dir.display()
            );
            self.problem(message, "Run `snowhook install` to remove that setting.");
            return Ok(());
        }
        let mut flaws = plan.flaws()?;
        flaws.retain(|(hook, flaw)| {
            if *flaw == Flaw::Leftover {
                self.note(
                    format!("{hook} is installed, but this {FILE_NAME} does not have it"),
                    Some("Another branch may need it. If none does, run `snowhook uninstall`, then `snowhook install`."),
                );
            }
            *flaw != Flaw::Leftover
        });
        if flaws.is_empty() {
            self.good(format!(
                "the hooks in {} are up to date",
                plan.hooks_dir().display()
            ));
        }
        let install = "Run `snowhook install`.";
        let force = "Run `snowhook install --force` to back it up and replace it.";
        for (hook, flaw) in flaws {
            let (message, fix) = match flaw {
                Flaw::Missing => ("is not installed, so Git does not run it", install),
                Flaw::Outdated => (
                    "was installed with other settings or another version",
                    install,
                ),
                Flaw::Foreign => (
                    "already has a hook that Snowhook did not write, so Snowhook does not run",
                    force,
                ),
                Flaw::Edited => ("was edited after Snowhook installed it", force),
                Flaw::NotExecutable => ("is not executable, so Git skips it", install),
                Flaw::Leftover => continue,
            };
            self.problem(format!("{hook} {message}"), fix);
        }
        Ok(())
    }

    fn check_program(&mut self, plan: &Plan, version: &str) -> Result<()> {
        let found = match plan.program() {
            Ok(found) => found,
            Err(NoProgram::WrongSetting(name)) => {
                let message = format!(
                    "the hooks cannot start: SNOWHOOK_BIN is set to `{name}`, but there is no program there"
                );
                self.problem(
                    message,
                    "Correct SNOWHOOK_BIN, or remove it from your environment.",
                );
                return Ok(());
            }
            Err(NoProgram::NotFound) => {
                self.problem(
                    "the hooks cannot start: the snowhook program is not in node_modules, .venv or on the PATH",
                    "Install it with `npm install -D snowhook`, `uv add --dev snowhook` or `cargo install snowhook`.",
                );
                return Ok(());
            }
        };
        let program = found.path;
        let shown = program.display();
        if found.is_for_a_while {
            self.note(
                format!("{shown} is on the PATH only in this terminal, so hooks may not find it elsewhere"),
                Some("Install Snowhook in the project or for your user, or set SNOWHOOK_BIN to a program that stays."),
            );
        }
        // The project's own files choose this program, so do not start it in a clone that someone
        // only looks at.
        if !plan.is_installed()? {
            self.good(format!("the hooks will use {shown}"));
            return Ok(());
        }
        // npm puts a script for `sh` and one for Windows next to each other. The hook uses the first.
        let for_windows = program.with_extension("cmd");
        let start = if cfg!(windows) && program.extension().is_none() && for_windows.is_file() {
            &for_windows
        } else {
            &program
        };
        let output = Command::new(start)
            .arg("--version")
            .stdin(Stdio::null())
            .output();
        let output = output.ok().filter(|output| output.status.success());
        let Some(output) = output else {
            let message = format!("the hooks use {shown}, which does not start");
            self.problem(message, "Install Snowhook again.");
            return Ok(());
        };
        let found = String::from_utf8_lossy(&output.stdout);
        let found = found.trim().trim_start_matches("snowhook ");
        if found == version {
            self.good(format!("the hooks use {shown}"));
        } else {
            let message =
                format!("the hooks use version {found} in {shown}, and this is {version}");
            self.note(message, None);
        }
        Ok(())
    }

    fn check_commands(&mut self, repo: &Repo, config: &Config) {
        let mut missing = false;
        for (hook, settings) in &config.hooks {
            for command in &settings.commands {
                let cwd = Path::new(command.cwd.as_deref().unwrap_or(""));
                let has_folder = repo.root.join(cwd).is_dir();
                if !has_folder && repo.tracks_folder(cwd) {
                    // A sparse checkout left it out, so the command has nothing to do here.
                    continue;
                }
                if let Err(reason) = runner::check_program(repo, command) {
                    missing = true;
                    let message = format!("`{}` in {hook} cannot run: {reason}", command.name);
                    let fix = if has_folder {
                        format!("Install it, or change `run` in {FILE_NAME}.")
                    } else {
                        format!("Create that folder, or change `cwd` in {FILE_NAME}.")
                    };
                    self.problem(message, &fix);
                }
            }
        }
        if !missing && !config.hooks.is_empty() {
            self.good("every command's program was found");
        }
    }

    /// Reads the settings with GitHub's `gh` program. They are never changed here.
    fn check_squash_settings(&mut self, repo: &Repo) {
        if !repo.has_remote() {
            return;
        }
        let settings = squash_settings(repo);
        if settings.is_none() && !repo.has_github_remote() {
            return;
        }
        let Some(settings) = settings else {
            let fix =
                "This needs GitHub's `gh` program, signed in with write access to the repository.";
            return self.note(
                "the squash merge settings on GitHub were not checked",
                Some(fix),
            );
        };
        if !settings.allowed {
            return self.good("squash merging is off on GitHub, so its settings do not matter");
        }
        if settings.title == "PR_TITLE" && matches!(settings.body.as_str(), "PR_BODY" | "BLANK") {
            return self.good("squash merges on GitHub use the checked pull request title");
        }
        self.note(
            "squash merges on GitHub can use text that Snowhook did not check",
            Some(
                "In the repository's settings, under Pull Requests, set the default commit message for squash \
                 merging to \"Pull request title and description\", or to \"Pull request title\" for a short history.",
            ),
        );
    }
}

struct SquashSettings {
    allowed: bool,
    title: String,
    body: String,
}

fn squash_settings(repo: &Repo) -> Option<SquashSettings> {
    let program = which::which("gh").ok()?;
    let mut child = Command::new(program)
        .args(["api", "repos/{owner}/{repo}", "--jq"])
        .arg("{allow_squash_merge, squash_merge_commit_title, squash_merge_commit_message}")
        .current_dir(&repo.root)
        .env("GH_PROMPT_DISABLED", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // The answer is a short line, so it fits in the pipe while this waits.
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait().ok()?.is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().ok()?;
    let settings: Value = serde_json::from_slice(&output.stdout).ok()?;
    let text = |key: &str| settings[key].as_str().unwrap_or_default().to_owned();
    Some(SquashSettings {
        // GitHub leaves this out for people without write access.
        allowed: settings["allow_squash_merge"].as_bool()?,
        title: text("squash_merge_commit_title"),
        body: text("squash_merge_commit_message"),
    })
}
