//! Turns a cargo-husky setup into a Snowhook config.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;

use crate::config::{FILE_NAME, HookName};
use crate::error::{Error, Result};
use crate::git::Repo;
use crate::init::{quoted, topmost_folders};
use crate::install::is_executable;

const PACKAGE: &str = "cargo-husky";
const USER_HOOKS: &str = ".cargo-husky/hooks";

pub struct Migration {
    /// The text of the new snowhook.toml.
    pub config: String,
    /// Where Cargo.toml files name cargo-husky: the file and the line.
    pub mentions: Vec<(PathBuf, usize)>,
    /// What could not be carried over.
    pub notes: Vec<String>,
}

/// Whether a package of this project depends on cargo-husky.
pub fn uses_cargo_husky(repo: &Repo) -> Result<bool> {
    Ok(!read(repo)?.mentions.is_empty())
}

pub fn from_cargo_husky(repo: &Repo) -> Result<Migration> {
    let setup = read(repo)?;
    if setup.mentions.is_empty() {
        return Err(Error::new(
            "no package in this repository depends on cargo-husky, so there is nothing to migrate",
        ));
    }
    if repo.root.join(FILE_NAME).symlink_metadata().is_ok() {
        return Err(Error::new(format!(
            "there is already a {FILE_NAME}, and it was not changed. Add the hooks from cargo-husky to it by hand"
        )));
    }
    let mut notes = Vec::new();
    let mut commands = Vec::new();
    if setup.features.contains("user-hooks") {
        // cargo-husky ignores its other features then.
        commands = user_hooks(repo, &mut notes)?;
    } else {
        for (feature, hook) in [
            ("precommit-hook", HookName::PreCommit),
            ("postmerge-hook", HookName::PostMerge),
            ("prepush-hook", HookName::PrePush),
        ] {
            if setup.features.contains(feature) {
                commands.extend(setup.cargo_commands().into_iter().map(|run| (hook, run)));
            }
        }
        if commands.is_empty() {
            notes.push("cargo-husky has no hook with a command to run, so there is none in the new config either".into());
        }
    }

    let mut config = String::from(
        "# Settings for Snowhook: https://github.com/eflandlord/snowhook\n\
         # Carried over from cargo-husky.\n",
    );
    for (hook, run) in commands {
        let _ = write!(config, "\n[[hooks.{hook}.commands]]\n");
        if run.starts_with("./") {
            let _ = writeln!(config, "name = {}", quoted(&format!("my {hook}")));
            let _ = writeln!(config, "run = {}\nshell = true", quoted(&run));
        } else {
            let name = run.split(' ').take(2).collect::<Vec<_>>().join(" ");
            let _ = writeln!(config, "name = {}\nrun = {}", quoted(&name), quoted(&run));
        }
    }
    Ok(Migration {
        config,
        mentions: setup.mentions,
        notes,
    })
}

#[derive(Default)]
struct Setup {
    features: BTreeSet<String>,
    mentions: Vec<(PathBuf, usize)>,
}

impl Setup {
    /// The commands in the order cargo-husky runs them.
    fn cargo_commands(&self) -> Vec<String> {
        let (all, all_fmt) = if self.features.contains("run-for-all") {
            (" --workspace", " --all")
        } else {
            ("", "")
        };
        [
            ("run-cargo-test", format!("cargo test{all}")),
            ("run-cargo-check", format!("cargo check{all}")),
            (
                "run-cargo-clippy",
                format!("cargo clippy{all} -- -D warnings"),
            ),
            ("run-cargo-fmt", format!("cargo fmt{all_fmt} -- --check")),
        ]
        .into_iter()
        .filter(|(feature, _)| self.features.contains(*feature))
        .map(|(_, command)| command)
        .collect()
    }
}

/// What `cargo metadata` says about a workspace.
#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_root: PathBuf,
}

#[derive(Deserialize)]
struct Package {
    manifest_path: PathBuf,
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    uses_default_features: bool,
    features: Vec<String>,
}

fn read(repo: &Repo) -> Result<Setup> {
    let mut setup = Setup::default();
    let text = |path: &Path| fs::read_to_string(repo.root.join(path)).unwrap_or_default();
    let found = repo.find_files(&["Cargo.toml"])?;
    // Most projects end here, without starting Cargo.
    if !found.iter().any(|path| text(path).contains(PACKAGE)) {
        return Ok(setup);
    }
    let mut manifests = BTreeSet::new();
    for folder in topmost_folders(&found) {
        let metadata = metadata(&repo.root.join(folder))?;
        let mut uses_it = false;
        for package in metadata.packages {
            for dependency in package.dependencies {
                if dependency.name != PACKAGE {
                    continue;
                }
                uses_it = true;
                manifests.insert(package.manifest_path.clone());
                setup.features.extend(dependency.features);
                if dependency.uses_default_features {
                    let default = ["prepush-hook", "run-cargo-test", "run-for-all"];
                    setup.features.extend(default.map(String::from));
                }
            }
        }
        if uses_it {
            manifests.insert(metadata.workspace_root.join("Cargo.toml"));
        }
    }
    for manifest in manifests {
        let lines = text(&manifest);
        let lines = lines
            .lines()
            .enumerate()
            .filter(|(_, line)| names_package(line));
        let shown = manifest.strip_prefix(&repo.root).unwrap_or(&manifest);
        setup
            .mentions
            .extend(lines.map(|(index, _)| (shown.to_owned(), index + 1)));
    }
    Ok(setup)
}

/// Cargo knows the packages of a workspace, their inherited settings and their renames.
fn metadata(folder: &Path) -> Result<Metadata> {
    let output = Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version=1", "--offline"])
        .current_dir(folder)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| Error::new(format!("cannot run cargo: {error}")))?;
    if !output.status.success() {
        let text = String::from_utf8_lossy(&output.stderr);
        return Err(Error::new(format!(
            "cargo cannot read this project: {}",
            text.trim()
        )));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|error| Error::new(format!("cannot understand `cargo metadata`: {error}")))
}

/// `cargo-husky = ...`, `[dev-dependencies.cargo-husky]` or `package = "cargo-husky"`.
fn names_package(line: &str) -> bool {
    let line = line.trim_start().replace(['"', '\'', ' '], "");
    let key = line.strip_prefix(PACKAGE);
    key.is_some_and(|rest| rest.starts_with(['=', '.']))
        || line.starts_with('[') && line.contains(&format!(".{PACKAGE}]"))
        || !line.starts_with('#') && line.contains(&format!("package={PACKAGE}"))
}

/// The person's own scripts stay where they are, and Snowhook calls them.
fn user_hooks(repo: &Repo, notes: &mut Vec<String>) -> Result<Vec<(HookName, String)>> {
    let folder = repo.root.join(USER_HOOKS);
    let files = fs::read_dir(&folder)
        .map_err(|error| Error::new(format!("cannot read {}: {error}", folder.display())))?;
    let mut names = Vec::new();
    for file in files.flatten().filter(|file| file.path().is_file()) {
        let name = file.file_name().to_string_lossy().into_owned();
        // cargo-husky skips these too.
        if is_executable(&file.path()) || HookName::from_name(&name).is_none() {
            names.push(name);
        } else {
            notes.push(format!(
                "{USER_HOOKS}/{name} is not executable, so it was left out"
            ));
        }
    }
    names.sort();
    let mut commands = Vec::new();
    for name in names {
        match HookName::from_name(&name) {
            Some(hook) => commands.push((hook, format!("./{USER_HOOKS}/{name} {{hook_args}}"))),
            None => notes.push(format!(
                "{USER_HOOKS}/{name} is not a hook, so it was left out"
            )),
        }
    }
    commands.sort();
    Ok(commands)
}
