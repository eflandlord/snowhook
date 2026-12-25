//! Writes, updates and removes hook scripts without ever losing someone else's hook.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::config::{Config, HookName};
use crate::error::{Error, Result};
use crate::git::Repo;

const MARKER: &str = "# Managed by Snowhook.";
const FOLDER_NOTE: &str = "# Also looks in: ";

/// Where a package manager puts the program, relative to the folder it was run in.
const PROGRAMS: [&str; 3] = [
    "node_modules/.bin/snowhook",
    ".venv/bin/snowhook",
    ".venv/Scripts/snowhook.exe",
];

/// What happened to one hook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Installed,
    UpToDate,
    /// The previous hook was moved to this file name first.
    BackedUp(String),
    /// Someone else's hook was left in place, so Snowhook does not run for it.
    Kept,
    Removed,
    /// The hook was removed and this backup put back.
    Restored(String),
}

/// What `install` is about to do. Nothing is written until [`Plan::apply`].
pub struct Plan {
    hooks_dir: PathBuf,
    /// Extra folders that hold the program, relative to the repository root.
    folders: BTreeSet<String>,
    wanted: Vec<HookName>,
    conflicts: Vec<HookName>,
}

impl Plan {
    /// `dir` is the folder the person ran `install` from.
    pub fn new(repo: &Repo, config: &Config, dir: &Path) -> Result<Self> {
        let hooks_dir = own_hooks_dir(repo)?;
        let wanted: Vec<_> = config
            .hooks
            .iter()
            .filter(|(_, hook)| !hook.commands.is_empty())
            .map(|(name, _)| *name)
            .collect();
        let mut conflicts = Vec::new();
        for hook in &wanted {
            if let Existing::Foreign = existing(&hooks_dir, *hook)? {
                conflicts.push(*hook);
            }
        }
        Ok(Plan {
            folders: program_folders(repo, &hooks_dir, dir)?,
            hooks_dir,
            wanted,
            conflicts,
        })
    }

    pub fn hooks_dir(&self) -> &Path {
        &self.hooks_dir
    }

    /// Hooks that exist and were not written by Snowhook.
    pub fn conflicts(&self) -> &[HookName] {
        &self.conflicts
    }

    /// Conflicting hooks are backed up and replaced only when `replace` says so.
    pub fn apply(&self, replace: impl Fn(HookName) -> bool) -> Result<Vec<(HookName, Action)>> {
        fs::create_dir_all(&self.hooks_dir)
            .map_err(|error| cannot("create", &self.hooks_dir, &error))?;
        let mut actions = Vec::new();
        for hook in HookName::ALL {
            let existing = existing(&self.hooks_dir, *hook)?;
            if !self.wanted.contains(hook) {
                if let Existing::Ours(_) = existing {
                    actions.push((*hook, remove(&self.hooks_dir, *hook)?));
                }
                continue;
            }
            let script = script(*hook, &self.folders);
            let action = match existing {
                Existing::Ours(current) if current == script => Action::UpToDate,
                Existing::Foreign if !replace(*hook) => Action::Kept,
                Existing::Foreign => {
                    let backup = back_up(&self.hooks_dir, *hook)?;
                    write_script(&self.hooks_dir, *hook, &script)?;
                    Action::BackedUp(backup)
                }
                Existing::Ours(_) | Existing::Missing => {
                    write_script(&self.hooks_dir, *hook, &script)?;
                    Action::Installed
                }
            };
            actions.push((*hook, action));
        }
        Ok(actions)
    }
}

/// Removes every hook Snowhook wrote and restores the newest backup of each.
pub fn uninstall(repo: &Repo) -> Result<Vec<(HookName, Action)>> {
    let hooks_dir = own_hooks_dir(repo)?;
    let mut actions = Vec::new();
    for hook in HookName::ALL {
        if let Existing::Ours(_) = existing(&hooks_dir, *hook)? {
            actions.push((*hook, remove(&hooks_dir, *hook)?));
        }
    }
    Ok(actions)
}

enum Existing {
    Missing,
    Ours(String),
    Foreign,
}

fn existing(hooks_dir: &Path, hook: HookName) -> Result<Existing> {
    let path = hooks_dir.join(hook.as_str());
    if !is_present(&path) {
        return Ok(Existing::Missing);
    }
    match fs::read(&path) {
        Ok(bytes) => Ok(match String::from_utf8(bytes) {
            Ok(text) if text.lines().take(5).any(|line| line.starts_with(MARKER)) => {
                Existing::Ours(text)
            }
            _ => Existing::Foreign,
        }),
        // A broken symlink is still someone's hook.
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Existing::Foreign),
        Err(error) => Err(cannot("read", &path, &error)),
    }
}

fn is_present(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn backup_name(hook: HookName, number: u32) -> String {
    match number {
        1 => format!("{hook}.snowhook-backup"),
        _ => format!("{hook}.snowhook-backup.{number}"),
    }
}

/// Moves the hook aside. A rename keeps its mode, and moves a symlink rather than its target.
fn back_up(hooks_dir: &Path, hook: HookName) -> Result<String> {
    let name = (1..)
        .map(|number| backup_name(hook, number))
        .find(|name| !is_present(&hooks_dir.join(name)))
        .expect("there is always a free number");
    let path = hooks_dir.join(hook.as_str());
    fs::rename(&path, hooks_dir.join(&name)).map_err(|error| cannot("back up", &path, &error))?;
    Ok(name)
}

fn remove(hooks_dir: &Path, hook: HookName) -> Result<Action> {
    let path = hooks_dir.join(hook.as_str());
    fs::remove_file(&path).map_err(|error| cannot("remove", &path, &error))?;
    let newest = (1..)
        .map(|number| backup_name(hook, number))
        .take_while(|name| is_present(&hooks_dir.join(name)))
        .last();
    let Some(backup) = newest else {
        return Ok(Action::Removed);
    };
    fs::rename(hooks_dir.join(&backup), &path).map_err(|error| cannot("restore", &path, &error))?;
    Ok(Action::Restored(backup))
}

/// Writes to a temporary file first, so Git never sees half a script.
fn write_script(hooks_dir: &Path, hook: HookName, script: &str) -> Result<()> {
    let path = hooks_dir.join(hook.as_str());
    let write = || -> io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(hooks_dir)?;
        file.write_all(script.as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.as_file()
                .set_permissions(fs::Permissions::from_mode(0o755))?;
        }
        file.persist(&path).map_err(|error| error.error)?;
        Ok(())
    };
    write().map_err(|error| cannot("write", &path, &error))
}

fn cannot(verb: &str, path: &Path, error: &io::Error) -> Error {
    Error::new(format!("cannot {verb} {}: {error}", path.display()))
}

/// The hooks folder, unless other repositories may share it.
fn own_hooks_dir(repo: &Repo) -> Result<PathBuf> {
    let hooks_dir = repo.hooks_dir()?;
    let hooks = resolve(&hooks_dir);
    if hooks.starts_with(resolve(&repo.root)) || hooks.starts_with(resolve(&repo.common_dir()?)) {
        return Ok(hooks_dir);
    }
    Err(Error::new(format!(
        "Git uses the hooks folder {}, which is outside this repository.\n\
         Other repositories may share it, so Snowhook will not change it.\n\
         This usually comes from the core.hooksPath setting. See where it is set:\n\
         \n    git config --show-origin --get core.hooksPath\n\
         \nTo give this repository its own hooks folder, run this and install again:\n\
         \n    git config --local core.hooksPath .git/hooks",
        hooks_dir.display()
    )))
}

/// Follows symlinks as far as the path exists, and keeps the rest as it is.
fn resolve(path: &Path) -> PathBuf {
    let mut missing: Vec<OsString> = Vec::new();
    let mut current = path;
    loop {
        if let Ok(found) = current.canonicalize() {
            return missing
                .iter()
                .rev()
                .fold(found, |path, part| path.join(part));
        }
        match (current.parent(), current.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_owned());
                current = parent;
            }
            _ => return path.to_owned(),
        }
    }
}

/// Folders below the root that hold the program: those around `dir`, and any recorded earlier.
fn program_folders(repo: &Repo, hooks_dir: &Path, dir: &Path) -> Result<BTreeSet<String>> {
    let mut folders = BTreeSet::new();
    let holds_program = |folder: &Path| {
        PROGRAMS
            .iter()
            .any(|program| is_present(&folder.join(program)))
    };
    let root = resolve(&repo.root);
    let dir = resolve(dir);
    for folder in dir.ancestors().take_while(|folder| *folder != root) {
        let Ok(relative) = folder.strip_prefix(&root) else {
            break;
        };
        let relative = relative.to_string_lossy().replace('\\', "/");
        if holds_program(folder) && !relative.contains(['\n', '\r']) {
            folders.insert(relative);
        }
    }
    for hook in HookName::ALL {
        if let Existing::Ours(script) = existing(hooks_dir, *hook)? {
            let recorded = script
                .lines()
                .filter_map(|line| line.strip_prefix(FOLDER_NOTE));
            folders.extend(
                recorded
                    .filter(|folder| holds_program(&root.join(folder)))
                    .map(str::to_owned),
            );
        }
    }
    Ok(folders)
}

fn script(hook: HookName, folders: &BTreeSet<String>) -> String {
    let notes: String = folders
        .iter()
        .map(|folder| format!("{FOLDER_NOTE}{folder}\n"))
        .collect();
    let dirs: String = folders
        .iter()
        .map(|folder| format!(" '{}'", folder.replace('\'', r"'\''")))
        .collect();
    let programs = PROGRAMS.join(" ");
    format!(
        r#"#!/bin/sh
{MARKER} Do not edit: `snowhook install` rewrites this file.
# https://github.com/eflandlord/snowhook
{notes}
[ "$SNOWHOOK" = 0 ] && exit 0

bin=$SNOWHOOK_BIN
if [ -n "$bin" ]; then
  command -v "$bin" >/dev/null 2>&1 || {{
    echo "snowhook: SNOWHOOK_BIN is set to '$bin', but there is no program there." >&2
    exit 1
  }}
else
  for dir in .{dirs}; do
    for file in {programs}; do
      [ -z "$bin" ] && [ -x "$dir/$file" ] && bin=$dir/$file
    done
  done
  [ -z "$bin" ] && command -v snowhook >/dev/null 2>&1 && bin=snowhook
fi

if [ -z "$bin" ]; then
  cat >&2 <<'HELP'
snowhook: this repository uses Snowhook, but the program was not found.
Install it in one of these ways, then try again:
  JavaScript or TypeScript:  npm install -D snowhook
  Python:                    uv add --dev snowhook
  Rust:                      cargo install snowhook
To skip hooks once, set SNOWHOOK=0.
HELP
  exit 1
fi

exec "$bin" run {hook} -- "$@"
"#
    )
}
