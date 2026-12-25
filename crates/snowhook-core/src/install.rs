//! Writes, updates and removes hook scripts without ever losing someone else's hook.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use tempfile::NamedTempFile;

use crate::config::{Config, FILE_NAME, HookName};
use crate::error::{Error, Result};
use crate::git::Repo;
use crate::migrate::husky;

const MARKER: &str = "# Managed by Snowhook.";
const FOLDER_NOTE: &str = "# Also looks in: ";
const CHECKSUM_NOTE: &str = "# Checksum: ";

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
    /// Someone added to Snowhook's script, so that copy was kept under this file name.
    EditsSaved(String),
}

/// What is wrong with a hook that should run, or should not be there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flaw {
    Missing,
    /// Snowhook's script, but not the one `install` would write now.
    Outdated,
    Foreign,
    Edited,
    /// Git skips hooks that are not executable.
    NotExecutable,
    /// Snowhook's script for a hook that snowhook.toml no longer has.
    Leftover,
}

/// A hook to install, and what its script has to call.
struct Wanted {
    name: HookName,
    checks_message: bool,
    has_commands: bool,
}

/// What Husky left in this clone of a project that does not use it any more.
pub struct OldHusky {
    /// Where Git looks for hooks because of Husky. [`Plan::apply`] ends that.
    pub hooks_dir: PathBuf,
    /// Hook scripts of the project that snowhook.toml does not mention.
    pub forgotten: Vec<String>,
    /// Other worktrees that lose their hooks, because they still use Husky.
    pub worktrees: Vec<PathBuf>,
}

/// What `install` is about to do. Nothing is written until [`Plan::apply`].
pub struct Plan {
    repo: Repo,
    hooks_dir: PathBuf,
    /// Extra folders that hold the program, relative to the repository root.
    folders: BTreeSet<String>,
    wanted: Vec<Wanted>,
    conflicts: Vec<HookName>,
    old_husky: Option<OldHusky>,
}

impl Plan {
    /// `dir` is the folder the person ran `install` from.
    pub fn new(repo: &Repo, config: &Config, dir: &Path) -> Result<Self> {
        let old_husky = old_husky(repo, config)?;
        let hooks_dir = match &old_husky {
            Some(_) => repo.common_dir()?.join("hooks"),
            None => repo.hooks_dir()?,
        };
        check_is_own(repo, &hooks_dir)?;
        let wanted: Vec<_> = HookName::ALL
            .iter()
            .map(|name| Wanted {
                name: *name,
                checks_message: *name == HookName::CommitMsg && config.messages.is_some(),
                has_commands: config
                    .hooks
                    .get(name)
                    .is_some_and(|hook| !hook.commands.is_empty()),
            })
            .filter(|hook| hook.checks_message || hook.has_commands)
            .collect();
        let mut conflicts = Vec::new();
        for hook in &wanted {
            if let Existing::Foreign | Existing::Edited = existing(&hooks_dir, hook.name)? {
                conflicts.push(hook.name);
            }
        }
        Ok(Plan {
            repo: repo.clone(),
            folders: program_folders(repo, &hooks_dir, dir)?,
            hooks_dir,
            wanted,
            conflicts,
            old_husky,
        })
    }

    pub fn old_husky(&self) -> Option<&OldHusky> {
        self.old_husky.as_ref()
    }

    pub fn hooks_dir(&self) -> &Path {
        &self.hooks_dir
    }

    /// Hooks that exist and were not written by Snowhook, or were edited since.
    pub fn conflicts(&self) -> &[HookName] {
        &self.conflicts
    }

    /// Everything that `apply` would change or leave broken.
    pub fn flaws(&self) -> Result<Vec<(HookName, Flaw)>> {
        let mut flaws = Vec::new();
        for hook in HookName::ALL {
            let wanted = self.wanted.iter().find(|wanted| wanted.name == *hook);
            let flaw = match (existing(&self.hooks_dir, *hook)?, wanted) {
                (Existing::Missing | Existing::Foreign, None) => continue,
                (Existing::Ours(_) | Existing::Edited, None) => Flaw::Leftover,
                (Existing::Missing, Some(_)) => Flaw::Missing,
                (Existing::Foreign, Some(_)) => Flaw::Foreign,
                (Existing::Edited, Some(_)) => Flaw::Edited,
                (Existing::Ours(text), Some(wanted)) => {
                    // Another worktree or folder may have recorded other folders. That is fine
                    // unless this one needs a folder of its own to find the program.
                    let recorded: BTreeSet<String> =
                        recorded_folders(&text).map(str::to_owned).collect();
                    let is_new = |folder| !recorded.contains(folder);
                    if text != script(wanted, &recorded)
                        || self.folders.iter().any(is_new) && self.find_program(&recorded).is_err()
                    {
                        Flaw::Outdated
                    } else if !is_executable(&self.hooks_dir.join(hook.as_str())) {
                        Flaw::NotExecutable
                    } else {
                        continue;
                    }
                }
            };
            flaws.push((*hook, flaw));
        }
        Ok(flaws)
    }

    /// The program the hooks will start, found the way their script does. The error names what
    /// they look for in vain.
    pub fn program(&self) -> std::result::Result<PathBuf, String> {
        self.find_program(&self.folders)
    }

    fn find_program(&self, folders: &BTreeSet<String>) -> std::result::Result<PathBuf, String> {
        let path = std::env::var_os("PATH");
        if let Some(name) = std::env::var_os("SNOWHOOK_BIN").filter(|name| !name.is_empty()) {
            return which::which_in(&name, path, &self.repo.root).map_err(|_| {
                let name = name.to_string_lossy();
                format!("SNOWHOOK_BIN is set to `{name}`, but there is no program there")
            });
        }
        std::iter::once("")
            .chain(folders.iter().map(String::as_str))
            .flat_map(|folder| PROGRAMS.map(|program| self.repo.root.join(folder).join(program)))
            .find(|program| program.is_file())
            .or_else(|| which::which_in("snowhook", path, &self.repo.root).ok())
            .ok_or_else(|| {
                "the snowhook program is not in node_modules, .venv or on the PATH".into()
            })
    }

    /// Conflicting hooks are backed up and replaced only when `replace` says so.
    pub fn apply(&self, replace: impl Fn(HookName) -> bool) -> Result<Vec<(HookName, Action)>> {
        let actions = self.write(replace, true)?;
        if self.old_husky.is_some() {
            // Last, so that there is no moment without hooks.
            let settings = self.repo.hooks_path_settings();
            let scopes: BTreeSet<_> = settings.into_iter().map(|(scope, _)| scope).collect();
            for scope in scopes {
                self.repo.unset_hooks_path(&scope)?;
            }
        }
        Ok(actions)
    }

    /// Installs what is missing, and removes and replaces nothing. Other worktrees use the same
    /// hooks folder, and their config may have more hooks than this one.
    pub fn add(&self) -> Result<Vec<(HookName, Action)>> {
        if let Some(old) = &self.old_husky {
            return Err(Error::new(format!(
                "Git still looks for hooks in {}, which Husky set. Run `snowhook install` to change that",
                old.hooks_dir.display()
            )));
        }
        self.write(|_| false, false)
    }

    fn write(
        &self,
        replace: impl Fn(HookName) -> bool,
        removes: bool,
    ) -> Result<Vec<(HookName, Action)>> {
        fs::create_dir_all(&self.hooks_dir)
            .map_err(|error| cannot("create", &self.hooks_dir, &error))?;
        let _lock = lock(&self.repo)?;
        let mut actions = Vec::new();
        for hook in HookName::ALL {
            let existing = existing(&self.hooks_dir, *hook)?;
            let Some(wanted) = self.wanted.iter().find(|wanted| wanted.name == *hook) else {
                if removes {
                    let action = remove(&self.hooks_dir, *hook, existing)?;
                    actions.extend(action.map(|action| (*hook, action)));
                }
                continue;
            };
            let script = script(wanted, &self.folders);
            let action = match existing {
                Existing::Ours(current) if current == script => Action::UpToDate,
                Existing::Foreign | Existing::Edited if !replace(*hook) => Action::Kept,
                Existing::Foreign | Existing::Edited => {
                    Action::BackedUp(replace_with_backup(&self.hooks_dir, *hook, &script)?)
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

/// CI runs its own checks, and nobody commits there.
pub fn is_ci() -> bool {
    std::env::var("CI").is_ok_and(|value| !matches!(value.as_str(), "" | "0" | "false"))
}

/// Removes every hook Snowhook wrote and restores the newest backup of each.
pub fn uninstall(repo: &Repo) -> Result<Vec<(HookName, Action)>> {
    let hooks_dir = repo.hooks_dir()?;
    check_is_own(repo, &hooks_dir)?;
    let _lock = lock(repo)?;
    let mut actions = Vec::new();
    for hook in HookName::ALL {
        let existing = existing(&hooks_dir, *hook)?;
        actions.extend(remove(&hooks_dir, *hook, existing)?.map(|action| (*hook, action)));
    }
    Ok(actions)
}

/// Makes installs that run at the same time take turns. The lock ends when the file is closed.
fn lock(repo: &Repo) -> Result<File> {
    let path = repo.common_dir()?.join("snowhook.lock");
    let open = || {
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)?;
        file.lock()?;
        Ok(file)
    };
    open().map_err(|error| cannot("lock", &path, &error))
}

enum Existing {
    Missing,
    Ours(String),
    /// Written by Snowhook, then changed by someone else.
    Edited,
    Foreign,
}

fn existing(hooks_dir: &Path, hook: HookName) -> Result<Existing> {
    let path = hooks_dir.join(hook.as_str());
    if !is_present(&path) {
        return Ok(Existing::Missing);
    }
    match fs::read(&path) {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            Ok(
                if !text.lines().take(5).any(|line| line.starts_with(MARKER)) {
                    Existing::Foreign
                } else if with_checksum(&without_checksum(&text)) == text {
                    Existing::Ours(text)
                } else {
                    Existing::Edited
                },
            )
        }
        // A folder or a broken symlink is still someone's.
        Err(_) if path.is_dir() => Ok(Existing::Foreign),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Existing::Foreign),
        Err(error) => Err(cannot("read", &path, &error)),
    }
}

/// Adds a line that shows later whether someone changed the script.
fn with_checksum(script: &str) -> String {
    // FNV-1a. It only has to notice edits, and must stay the same in every version.
    let hash = script
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    let after_marker = script
        .match_indices('\n')
        .nth(1)
        .map_or(script.len(), |(at, _)| at + 1);
    let (head, tail) = script.split_at(after_marker);
    format!("{head}{CHECKSUM_NOTE}{hash:016x}\n{tail}")
}

fn without_checksum(script: &str) -> String {
    script
        .split_inclusive('\n')
        .filter(|line| !line.starts_with(CHECKSUM_NOTE))
        .collect()
}

fn is_present(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// The number in `<name>`, `<name>.2`, `<name>.3` and so on, of the newest copy.
fn newest_copy(hooks_dir: &Path, name: &str) -> Option<u32> {
    let files = fs::read_dir(hooks_dir).ok()?.flatten();
    files
        .filter_map(|file| {
            let file = file.file_name();
            let rest = file.to_str()?.strip_prefix(name)?;
            if rest.is_empty() {
                Some(1)
            } else {
                rest.strip_prefix('.')?.parse().ok()
            }
        })
        .max()
}

fn numbered(name: &str, number: u32) -> String {
    if number == 1 {
        name.to_owned()
    } else {
        format!("{name}.{number}")
    }
}

/// A name after every copy that exists, so nothing is overwritten.
fn free_name(hooks_dir: &Path, name: &str) -> String {
    numbered(
        name,
        newest_copy(hooks_dir, name).map_or(1, |number| number + 1),
    )
}

fn backup_name(hook: HookName) -> String {
    format!("{hook}.snowhook-backup")
}

/// Moves the hook aside and puts the script in its place. A rename keeps the hook's mode, and
/// moves a symlink rather than its target.
fn replace_with_backup(hooks_dir: &Path, hook: HookName, script: &str) -> Result<String> {
    let path = hooks_dir.join(hook.as_str());
    // Written first: if the disk is full, the old hook has not been touched yet.
    let file = prepare_script(hooks_dir, script).map_err(|error| cannot("write", &path, &error))?;
    let name = free_name(hooks_dir, &backup_name(hook));
    let backup = hooks_dir.join(&name);
    fs::rename(&path, &backup).map_err(|error| cannot("back up", &path, &error))?;
    if let Err(error) = file.persist(&path) {
        let _ = fs::rename(&backup, &path);
        return Err(cannot("write", &path, &error.error));
    }
    Ok(name)
}

/// Removes Snowhook's script and restores the newest backup. Someone else's hook is left alone.
fn remove(hooks_dir: &Path, hook: HookName, existing: Existing) -> Result<Option<Action>> {
    let path = hooks_dir.join(hook.as_str());
    let edits = match existing {
        Existing::Missing | Existing::Foreign => return Ok(None),
        Existing::Ours(_) => None,
        Existing::Edited => {
            let name = free_name(hooks_dir, &format!("{hook}.snowhook-edited"));
            fs::rename(&path, hooks_dir.join(&name))
                .map_err(|error| cannot("move", &path, &error))?;
            Some(name)
        }
    };
    let backup = newest_copy(hooks_dir, &backup_name(hook))
        .map(|number| numbered(&backup_name(hook), number));
    match &backup {
        // This replaces the script in one step, so the hook is never missing.
        Some(backup) => fs::rename(hooks_dir.join(backup), &path)
            .map_err(|error| cannot("restore", &path, &error))?,
        None if edits.is_none() => {
            fs::remove_file(&path).map_err(|error| cannot("remove", &path, &error))?;
        }
        None => {}
    }
    Ok(Some(match (edits, backup) {
        (Some(edits), _) => Action::EditsSaved(edits),
        (None, Some(backup)) => Action::Restored(backup),
        (None, None) => Action::Removed,
    }))
}

/// Writes to a temporary file first, so Git never sees half a script.
fn write_script(hooks_dir: &Path, hook: HookName, script: &str) -> Result<()> {
    let path = hooks_dir.join(hook.as_str());
    prepare_script(hooks_dir, script)
        .and_then(|file| file.persist(&path).map_err(|error| error.error))
        .map(drop)
        .map_err(|error| cannot("write", &path, &error))
}

fn prepare_script(hooks_dir: &Path, script: &str) -> io::Result<NamedTempFile> {
    let mut file = NamedTempFile::new_in(hooks_dir)?;
    file.write_all(script.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o755))?;
    }
    Ok(file)
}

fn cannot(verb: &str, path: &Path, error: &io::Error) -> Error {
    Error::new(format!("cannot {verb} {}: {error}", path.display()))
}

/// While the project uses Husky, its hooks folder may hold the person's own scripts, so this fails.
fn old_husky(repo: &Repo, config: &Config) -> Result<Option<OldHusky>> {
    let settings = repo.hooks_path_settings();
    let is_ours = |scope: &str| matches!(scope, "local" | "worktree");
    let Some((scope, value)) = settings.last().filter(|(scope, _)| is_ours(scope)) else {
        return Ok(None);
    };
    // Husky's own files may be gone, or someone made this folder without Husky.
    let is_named_so = |value: &str| Path::new(value).ends_with(".husky");
    let set_by_husky = husky::folder(repo, value);
    let is_certain = set_by_husky.is_some();
    if !is_certain && !is_named_so(value) {
        return Ok(None);
    }
    let folder = set_by_husky.unwrap_or_else(|| repo.root.join(value));
    let hooks_dir = repo.hooks_dir()?;
    if husky::is_used(repo)? {
        return Err(Error::new(format!(
            "Git uses the hooks folder of Husky, {}, and package.json still lists Husky. Nothing was changed.\n\
             Run `snowhook migrate` to see how to move its hooks to Snowhook.",
            hooks_dir.display()
        )));
    }
    let forgotten = uncalled_scripts(repo, config, &folder);
    if !is_certain && !forgotten.is_empty() {
        let scope = if scope == "local" { "" } else { "--worktree " };
        return Err(Error::new(format!(
            "Git uses the hooks folder {}, and there is no sign that Husky set it. Nothing was changed.\n\
             {FILE_NAME} does not call these scripts in it, so they would stop running: {}\n\
             Add the ones you need to {FILE_NAME}. Then run this and install again:\n\
             \n    git config {scope}--unset core.hooksPath",
            hooks_dir.display(),
            forgotten.join(", ")
        )));
    }
    let is_from_husky = |(scope, value): &(String, String)| {
        is_ours(scope) && (is_named_so(value) || husky::folder(repo, value).is_some())
    };
    if !settings.iter().all(is_from_husky) {
        return Err(Error::new(format!(
            "Git uses the hooks folder of Husky, {}, and your Git settings name another one too. Nothing was changed.\n\
             See where core.hooksPath is set, and remove what you do not need:\n\
             \n    git config --show-origin --get-all core.hooksPath",
            hooks_dir.display()
        )));
    }
    // A setting for one worktree does not matter to the others.
    let is_shared = settings.iter().any(|(scope, _)| scope == "local");
    Ok(Some(OldHusky {
        hooks_dir,
        forgotten,
        worktrees: if is_shared {
            other_worktrees_with_husky(repo)?
        } else {
            Vec::new()
        },
    }))
}

/// The hook scripts in `folder` that no command mentions.
fn uncalled_scripts(repo: &Repo, config: &Config, folder: &Path) -> Vec<String> {
    let commands = config.hooks.values().flat_map(|hook| &hook.commands);
    let commands: Vec<_> = commands.map(|command| command.run.text()).collect();
    let is_called = |path: &str| commands.iter().any(|command| command.contains(path));
    let folder = folder.strip_prefix(&repo.root).unwrap_or(folder);
    HookName::ALL
        .iter()
        .map(|hook| folder.join(hook.as_str()))
        .filter(|path| repo.root.join(path).is_file())
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .filter(|path| !is_called(path))
        .collect()
}

fn other_worktrees_with_husky(repo: &Repo) -> Result<Vec<PathBuf>> {
    let mut worktrees = repo.worktrees()?;
    worktrees.retain(|path| {
        resolve(path) != resolve(&repo.root)
            // The folder of a worktree may be gone.
            && Repo::discover_by_folder(path)
                .is_ok_and(|other| other.is_some_and(|other| husky::is_used(&other).unwrap_or(true)))
    });
    Ok(worktrees)
}

/// Fails when other repositories may share the hooks folder.
fn check_is_own(repo: &Repo, hooks_dir: &Path) -> Result<()> {
    let common_dir = repo.common_dir()?;
    let hooks = resolve(hooks_dir);
    let contains_hooks = |folder: &Path| hooks.starts_with(resolve(folder));
    let problem = if repo.hooks_path_is_global() {
        "which your Git settings use for every repository"
    } else if contains_hooks(&repo.root)
        || contains_hooks(&common_dir)
        || repo
            .worktrees()?
            .iter()
            .any(|folder| contains_hooks(folder))
    {
        return Ok(());
    } else {
        "which is outside this repository"
    };
    Err(Error::new(format!(
        "Git uses the hooks folder {}, {problem}.\n\
         Other repositories may share it, so Snowhook will not change it.\n\
         This comes from the core.hooksPath setting, or from a symlink. See where it is set:\n\
         \n    git config --show-origin --get core.hooksPath\n\
         \nTo give this repository its own hooks folder, run this and install again:\n\
         \n    git config --local core.hooksPath \"{}\"",
        hooks_dir.display(),
        common_dir.join("hooks").display()
    )))
}

#[cfg(unix)]
pub(crate) fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|file| file.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
pub(crate) fn is_executable(_: &Path) -> bool {
    true
}

/// Follows symlinks and `..` the way the system does. Parts that do not exist yet are kept.
fn resolve(path: &Path) -> PathBuf {
    let mut resolved = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                resolved.pop();
            }
            part => resolved.push(part),
        }
        if let Ok(found) = resolved.canonicalize() {
            resolved = found;
        }
    }
    resolved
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
    // Every worktree uses the same hooks, so a folder counts when any of them has it.
    let mut roots = repo.worktrees()?;
    roots.push(root);
    let is_used = |folder: &&str| roots.iter().any(|root| holds_program(&root.join(folder)));
    for hook in HookName::ALL {
        if let Existing::Ours(script) = existing(hooks_dir, *hook)? {
            folders.extend(recorded_folders(&script).filter(is_used).map(str::to_owned));
        }
    }
    Ok(folders)
}

fn recorded_folders(script: &str) -> impl Iterator<Item = &str> {
    script
        .lines()
        .filter_map(|line| line.strip_prefix(FOLDER_NOTE))
}

fn script(hook: &Wanted, folders: &BTreeSet<String>) -> String {
    let run = format!("exec \"$bin\" run {} -- \"$@\"\n", hook.name);
    let steps = match (hook.checks_message, hook.has_commands) {
        (true, true) => format!("\"$bin\" commit-msg --hook \"$1\" || exit $?\n{run}"),
        (true, false) => "exec \"$bin\" commit-msg --hook \"$1\"\n".into(),
        (false, _) => run,
    };
    let notes: String = folders
        .iter()
        .map(|folder| format!("{FOLDER_NOTE}{folder}\n"))
        .collect();
    let dirs: String = folders
        .iter()
        .map(|folder| format!(" './{}'", folder.replace('\'', r"'\''")))
        .collect();
    let programs = PROGRAMS.join(" ");
    with_checksum(&format!(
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

{steps}"#
    ))
}
