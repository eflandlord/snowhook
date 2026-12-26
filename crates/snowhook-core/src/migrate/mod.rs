//! Turns the setup of another hooks manager into a Snowhook config.

mod cargo_husky;
pub(crate) mod husky;

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use crate::config::{FILE_NAME, HookName};
use crate::error::{Error, Result};
use crate::git::Repo;
use crate::init::quoted;

/// Everything a move to Snowhook would change. Nothing is written until [`Migration::write`].
#[derive(Default)]
pub struct Migration {
    /// The text of the new snowhook.toml.
    pub config: String,
    pub edits: Vec<Edit>,
    /// What could not be carried over, or has to be changed by hand.
    pub notes: Vec<String>,
    /// What the person has to do afterwards.
    pub steps: Vec<String>,
}

/// A change to a file of the project.
pub struct Edit {
    /// Relative to the root of the repository.
    pub path: PathBuf,
    /// One line for each change, with the place where it is.
    pub changes: Vec<String>,
    text: String,
}

/// A command for the new config.
struct Carried {
    hook: HookName,
    name: String,
    run: String,
    shell: bool,
    stages_files: bool,
}

/// What was found of one tool.
#[derive(Default)]
struct Found {
    commands: Vec<Carried>,
    edits: Vec<Edit>,
    notes: Vec<String>,
    steps: Vec<String>,
}

/// The hooks managers that a package of this project still depends on.
pub fn old_tools(repo: &Repo) -> Result<Vec<&'static str>> {
    let mut tools = Vec::new();
    if cargo_husky::is_used(repo)? {
        tools.push("cargo-husky");
    }
    if husky::is_used(repo)? {
        tools.push("Husky");
    }
    Ok(tools)
}

impl Migration {
    pub fn plan(repo: &Repo) -> Result<Self> {
        let tools = old_tools(repo)?;
        if tools.is_empty() {
            return Err(Error::new(
                "no package in this repository depends on Husky or cargo-husky, so there is nothing to migrate",
            ));
        }
        let names = tools.join(" and ");
        if repo.root.join(FILE_NAME).symlink_metadata().is_ok() {
            return Err(Error::new(format!(
                "there is already a {FILE_NAME}, and nothing was changed. Add the hooks from {names} to it by hand"
            )));
        }
        let mut found = Found::default();
        let has_cargo_husky = cargo_husky::is_used(repo)?;
        for part in [
            cargo_husky::read(repo)?,
            husky::read(repo, has_cargo_husky)?,
        ] {
            found.commands.extend(part.commands);
            found.edits.extend(part.edits);
            found.notes.extend(part.notes);
            found.steps.extend(part.steps);
        }
        if !husky::is_used(repo)? {
            found.steps.push(
                "Run `snowhook install --force`. It backs up the hooks from cargo-husky.".into(),
            );
        }
        if found.commands.is_empty() {
            found.notes.push(format!(
                "{names} has no hook with a command to run, so there is none in the new config either"
            ));
        }
        found.commands.sort_by_key(|command| command.hook);
        let mut config = format!(
            "# Settings for Snowhook: https://github.com/eflandlord/snowhook\n\
             # Carried over from {names}.\n"
        );
        for command in &found.commands {
            let _ = write!(
                config,
                "\n[[hooks.{}.commands]]\nname = {}\nrun = {}\n",
                command.hook,
                quoted(&command.name),
                quoted(&command.run)
            );
            for (is_set, setting) in [
                (command.shell, "shell"),
                (command.stages_files, "stages_files"),
            ] {
                if is_set {
                    let _ = writeln!(config, "{setting} = true");
                }
            }
        }
        Ok(Migration {
            config,
            edits: found.edits,
            notes: found.notes,
            steps: found.steps,
        })
    }

    /// Writes everything, or puts back what it had changed.
    pub fn write(&self, repo: &Repo) -> Result<()> {
        let mut originals = Vec::new();
        for edit in &self.edits {
            let path = repo.root.join(&edit.path);
            let original = fs::read(&path).map_err(|error| cannot("read", &path, &error))?;
            // Fails now, and not halfway, when the file is read-only.
            fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .map_err(|error| cannot("write", &path, &error))?;
            originals.push((path, original));
        }
        write_config(repo, &self.config)?;
        for (index, edit) in self.edits.iter().enumerate() {
            let path = &originals[index].0;
            if let Err(error) = fs::write(path, &edit.text) {
                for (path, original) in &originals[..=index] {
                    let _ = fs::write(path, original);
                }
                let _ = fs::remove_file(repo.root.join(FILE_NAME));
                return Err(cannot("write", path, &error));
            }
        }
        Ok(())
    }
}

/// Never replaces a file, even one that appeared a moment ago.
pub fn write_config(repo: &Repo, config: &str) -> Result<()> {
    use std::io::Write as _;
    let path = repo.root.join(FILE_NAME);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|error| cannot("write", &path, &error))?;
    file.write_all(config.as_bytes()).map_err(|error| {
        // Half a config would be in the way of the next try.
        drop(file);
        let _ = fs::remove_file(&path);
        cannot("write", &path, &error)
    })
}

fn read_text(repo: &Repo, path: &Path) -> Result<String> {
    let path = repo.root.join(path);
    fs::read_to_string(&path).map_err(|error| cannot("read", &path, &error))
}

fn cannot(verb: &str, path: &Path, error: &std::io::Error) -> Error {
    Error::new(format!("cannot {verb} {}: {error}", path.display()))
}

/// A path as people write it on every system.
fn shown(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}
