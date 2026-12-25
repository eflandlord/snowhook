//! Reads a cargo-husky setup.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;
use toml_edit::{DocumentMut, Item, TableLike};

use super::{Carried, Edit, Found, shown};
use crate::config::HookName;
use crate::error::{Error, Result};
use crate::git::Repo;
use crate::init::topmost_folders;
use crate::install::is_executable;

const PACKAGE: &str = "cargo-husky";
const USER_HOOKS: &str = ".cargo-husky/hooks";

/// Whether a package of this project depends on cargo-husky.
pub(super) fn is_used(repo: &Repo) -> Result<bool> {
    Ok(!setup(repo)?.manifests.is_empty())
}

pub(super) fn read(repo: &Repo) -> Result<Found> {
    let setup = setup(repo)?;
    let mut found = Found::default();
    if setup.manifests.is_empty() {
        return Ok(found);
    }
    if setup.features.contains("user-hooks") {
        // cargo-husky ignores its other features then.
        found.commands = user_hooks(repo, &mut found.notes)?;
    } else {
        for (feature, hook) in [
            ("precommit-hook", HookName::PreCommit),
            ("postmerge-hook", HookName::PostMerge),
            ("prepush-hook", HookName::PrePush),
        ] {
            if setup.features.contains(feature) {
                let commands = setup.cargo_commands().into_iter().map(|run| Carried {
                    hook,
                    name: run.split(' ').take(2).collect::<Vec<_>>().join(" "),
                    run,
                    shell: false,
                    stages_files: false,
                });
                found.commands.extend(commands);
            }
        }
    }
    for path in &setup.manifests {
        let text = super::read_text(repo, path)?;
        let mut places: Vec<_> = text
            .lines()
            .enumerate()
            .filter(|(_, line)| names_package(line))
            .map(|(index, _)| format!("{}:{}", shown(path), index + 1))
            .collect();
        if places.is_empty() {
            // It uses a name that the workspace gave to cargo-husky.
            places.push(shown(path));
        }
        match without_package(&text, &setup.names) {
            Some(text) => found.edits.push(Edit {
                path: path.clone(),
                changes: places
                    .iter()
                    .map(|place| format!("{place}: remove {PACKAGE}"))
                    .collect(),
                text,
            }),
            None => found.notes.extend(places.iter().map(|place| {
                format!("remove {PACKAGE} from {place} by hand, because a feature needs it")
            })),
        }
    }
    if repo.root.join("Cargo.lock").is_file() {
        found
            .steps
            .push("Run `cargo check`, which takes cargo-husky out of Cargo.lock.".into());
    }
    Ok(found)
}

/// The manifest without cargo-husky, or `None` when a feature names it.
fn without_package(text: &str, names: &BTreeSet<String>) -> Option<String> {
    let has_crlf = text.contains("\r\n");
    let mut manifest: DocumentMut = text.replace("\r\n", "\n").parse().ok()?;
    if feature_needs(&manifest, names) {
        return None;
    }
    remove_package(manifest.as_table_mut(), names);
    if let Some(workspace) = table_in(manifest.as_table_mut(), "workspace") {
        remove_package(workspace, names);
    }
    if let Some(targets) = table_in(manifest.as_table_mut(), "target") {
        for (_, target) in targets.iter_mut() {
            if let Some(target) = target.as_table_like_mut() {
                remove_package(target, names);
            }
        }
    }
    let text = manifest.to_string();
    Some(if has_crlf {
        text.replace('\n', "\r\n")
    } else {
        text
    })
}

const DEPENDENCIES: [&str; 5] = [
    "dependencies",
    "dev-dependencies",
    "dev_dependencies",
    "build-dependencies",
    "build_dependencies",
];

fn table_in<'a>(parent: &'a mut dyn TableLike, name: &str) -> Option<&'a mut dyn TableLike> {
    parent.get_mut(name)?.as_table_like_mut()
}

/// `names` are the names that packages of this workspace use for cargo-husky.
fn is_package(key: &str, dependency: &Item, names: &BTreeSet<String>) -> bool {
    let is_inherited = dependency.get("workspace").and_then(Item::as_bool) == Some(true);
    match dependency.get("package").and_then(Item::as_str) {
        Some(package) => package == PACKAGE,
        None if is_inherited => names.contains(key),
        None => key == PACKAGE,
    }
}

/// Whether a feature turns cargo-husky on, so that Cargo would reject the manifest without it.
fn feature_needs(manifest: &DocumentMut, names: &BTreeSet<String>) -> bool {
    let targets = manifest.get("target").and_then(Item::as_table_like);
    let targets = targets.into_iter().flat_map(TableLike::iter);
    let keys: BTreeSet<_> = std::iter::once(manifest.as_item())
        .chain(targets.map(|(_, target)| target))
        .flat_map(|owner| DEPENDENCIES.map(|name| owner.get(name)))
        .flatten()
        .filter_map(Item::as_table_like)
        .flat_map(TableLike::iter)
        .filter(|(key, dependency)| is_package(key, dependency, names))
        .map(|(key, _)| key)
        .collect();
    let features = manifest.get("features").and_then(Item::as_table_like);
    features
        .into_iter()
        .flat_map(TableLike::iter)
        .filter_map(|(_, parts)| parts.as_array())
        .flatten()
        .filter_map(|part| part.as_str())
        .any(|part| {
            let part = part.strip_prefix("dep:").unwrap_or(part);
            keys.contains(part.split(['/', '?']).next().unwrap_or_default())
        })
}

/// Removes cargo-husky from every list of dependencies in `owner`, and lists that are then empty.
fn remove_package(owner: &mut dyn TableLike, names: &BTreeSet<String>) {
    for name in DEPENDENCIES {
        let Some(dependencies) = table_in(owner, name) else {
            continue;
        };
        let keys: Vec<_> = dependencies
            .iter()
            .filter(|(key, dependency)| is_package(key, dependency, names))
            .map(|(key, _)| key.to_owned())
            .collect();
        for key in &keys {
            dependencies.remove(key);
        }
        let has_comment = owner
            .get(name)
            .and_then(Item::as_table)
            .and_then(|table| table.decor().prefix()?.as_str())
            .is_some_and(|prefix| prefix.contains('#'));
        if !keys.is_empty() && !has_comment && table_in(owner, name).is_some_and(|t| t.is_empty()) {
            owner.remove(name);
        }
    }
}

#[derive(Default)]
struct Setup {
    features: BTreeSet<String>,
    /// The Cargo.toml files that name cargo-husky, relative to the repository.
    manifests: BTreeSet<PathBuf>,
    /// What the packages call it. Usually that is its own name.
    names: BTreeSet<String>,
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
    rename: Option<String>,
    uses_default_features: bool,
    features: Vec<String>,
}

fn setup(repo: &Repo) -> Result<Setup> {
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
                setup
                    .names
                    .insert(dependency.rename.unwrap_or(dependency.name));
                if dependency.uses_default_features {
                    let default = ["prepush-hook", "run-cargo-test", "run-for-all"];
                    setup.features.extend(default.map(String::from));
                }
            }
        }
        if uses_it {
            let root = metadata.workspace_root.join("Cargo.toml");
            if text(&root).lines().any(names_package) {
                manifests.insert(root);
            }
        }
    }
    setup.manifests = manifests
        .into_iter()
        .map(|path| path.strip_prefix(&repo.root).unwrap_or(&path).to_owned())
        .collect();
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
fn user_hooks(repo: &Repo, notes: &mut Vec<String>) -> Result<Vec<Carried>> {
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
            Some(hook) => commands.push(Carried {
                hook,
                name: format!("my {hook}"),
                run: format!("./{USER_HOOKS}/{name} {{hook_args}}"),
                shell: true,
                stages_files: hook == HookName::PreCommit
                    && super::husky::stages_files(&super::read_text(
                        repo,
                        &Path::new(USER_HOOKS).join(&name),
                    )?),
            }),
            None => notes.push(format!(
                "{USER_HOOKS}/{name} is not a hook, so it was left out"
            )),
        }
    }
    Ok(commands)
}
