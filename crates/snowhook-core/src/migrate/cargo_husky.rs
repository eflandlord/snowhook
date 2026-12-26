//! Reads a cargo-husky setup.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;
use toml_edit::{Document, Item, Table, TableLike};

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
            Ok(new) => {
                // A line in `[patch]` is not a dependency, so it is still there.
                let stays: BTreeSet<_> = new.lines().filter(|line| names_package(line)).collect();
                for (index, line) in text.lines().enumerate() {
                    if stays.contains(line) {
                        let place = format!("{}:{}", shown(path), index + 1);
                        places.retain(|other| *other != place);
                        found.notes.push(format!(
                            "{place} still names {PACKAGE}. If nothing needs that line, remove it by hand"
                        ));
                    }
                }
                found.edits.push(Edit {
                    path: path.clone(),
                    changes: places
                        .iter()
                        .map(|place| format!("{place}: remove {PACKAGE}"))
                        .collect(),
                    text: new,
                });
            }
            Err(reason) => found.notes.extend(
                places
                    .iter()
                    .map(|place| format!("remove {PACKAGE} from {place} by hand, {reason}")),
            ),
        }
    }
    if repo.root.join("Cargo.lock").is_file() {
        found
            .steps
            .push("Run `cargo check`, which takes cargo-husky out of Cargo.lock.".into());
    }
    Ok(found)
}

/// The manifest without cargo-husky, or why a person has to do it. Only whole lines are cut, so
/// that everything else stays as it is.
fn without_package(text: &str, names: &BTreeSet<String>) -> std::result::Result<String, String> {
    let unclear = || "because Snowhook cannot edit that line".to_owned();
    let body = text.trim_start_matches('\u{feff}');
    let manifest = Document::parse(body).map_err(|_| unclear())?;
    if feature_needs(&manifest, names) {
        return Err("because a feature needs it".into());
    }
    let mut cuts = Vec::new();
    for list in dependency_lists(&manifest) {
        cut_package(body, list, names, &mut cuts).ok_or_else(unclear)?;
    }
    let shorter = without_ranges(body, cuts);
    let is_gone = Document::parse(shorter.as_str()).is_ok_and(|manifest| {
        dependency_lists(&manifest)
            .into_iter()
            .all(|list| packages_in(list, names).is_empty())
    });
    if !is_gone {
        return Err(unclear());
    }
    Ok(format!("{}{shorter}", &text[..text.len() - body.len()]))
}

/// Notes the lines about cargo-husky in one list. `None` when they hold something else too.
fn cut_package(
    text: &str,
    list: &Item,
    names: &BTreeSet<String>,
    cuts: &mut Vec<Range<usize>>,
) -> Option<()> {
    let packages = packages_in(list, names);
    if packages.is_empty() {
        return Some(());
    }
    let list = list.as_table()?;
    let first = cuts.len();
    for key in &packages {
        cut_entry(text, list, key, cuts)?;
    }
    if list.iter().count() > packages.len() || list.is_implicit() || list.is_dotted() {
        return Some(());
    }
    // The header goes too, unless someone wrote a comment for this list.
    let header = whole_lines(text, list.span()?);
    let last = cuts[first..].iter().map(|cut| cut.end).max()?;
    let is_cut = |at: usize| cuts[first..].iter().any(|cut| cut.contains(&at));
    let mut at = header.end;
    while at < last {
        let line = whole_lines(text, at..at);
        if !is_cut(at) && !text[line.clone()].trim().is_empty() {
            return Some(());
        }
        at = line.end;
    }
    let line_before = text[..header.start].lines().next_back().unwrap_or_default();
    if !line_before.trim_start().starts_with('#') && !text[header.clone()].contains('#') {
        cuts.push(header);
    }
    Some(())
}

/// `key = ...`, every `key.x = ...`, or `[list.key]` with its lines.
fn cut_entry(text: &str, table: &Table, key: &str, cuts: &mut Vec<Range<usize>>) -> Option<()> {
    let (key, item) = table.get_key_value(key)?;
    let Some(inner) = item.as_table() else {
        cuts.push(whole_lines(text, key.span()?.start..item.span()?.end));
        return Some(());
    };
    if !inner.is_dotted() && !inner.is_implicit() {
        cuts.push(whole_lines(text, inner.span()?));
    }
    inner
        .iter()
        .try_for_each(|(key, _)| cut_entry(text, inner, key, cuts))
}

fn whole_lines(text: &str, range: Range<usize>) -> Range<usize> {
    let start = text[..range.start].rfind('\n').map_or(0, |at| at + 1);
    let end = text[range.end..].find('\n');
    start..end.map_or(text.len(), |at| range.end + at + 1)
}

/// Where two empty lines would meet, one of them goes too.
fn without_ranges(text: &str, mut cuts: Vec<Range<usize>>) -> String {
    cuts.sort_by_key(|cut| cut.start);
    let mut result = String::new();
    let mut at = 0;
    for (index, cut) in cuts.iter().enumerate() {
        result.push_str(&text[at.min(cut.start)..cut.start]);
        at = cut.end;
        if cuts.get(index + 1).is_some_and(|next| next.start <= at) {
            continue;
        }
        let before = result.trim_end_matches([' ', '\t', '\r', '\n']).len();
        let is_after_empty_line = before == 0 || result[before..].matches('\n').count() > 1;
        let next = whole_lines(text, at..at);
        if !is_after_empty_line {
            continue;
        }
        if at == text.len() {
            let line = result.trim_end_matches('\n').trim_end_matches('\r').len();
            let line = whole_lines(&result, line..line);
            result.truncate(line.end);
        } else if text[next.clone()].trim().is_empty() {
            at = next.end;
        }
    }
    result.push_str(&text[at..]);
    result
}

const DEPENDENCIES: [&str; 5] = [
    "dependencies",
    "dev-dependencies",
    "dev_dependencies",
    "build-dependencies",
    "build_dependencies",
];

/// Every list of dependencies in a manifest: its own, those of a workspace and those of a target.
fn dependency_lists(manifest: &Table) -> Vec<&Item> {
    let targets = manifest.get("target").and_then(Item::as_table_like);
    let targets = targets.into_iter().flat_map(TableLike::iter);
    let owners = targets
        .map(|(_, target)| target)
        .chain(manifest.get("workspace"))
        .filter_map(Item::as_table_like);
    std::iter::once(manifest as &dyn TableLike)
        .chain(owners)
        .flat_map(|owner| DEPENDENCIES.map(|name| owner.get(name)))
        .flatten()
        .collect()
}

/// The keys in one list that stand for cargo-husky.
fn packages_in<'a>(list: &'a Item, names: &BTreeSet<String>) -> Vec<&'a str> {
    let entries = list.as_table_like().into_iter().flat_map(TableLike::iter);
    entries
        .filter(|(key, dependency)| is_package(key, dependency, names))
        .map(|(key, _)| key)
        .collect()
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
fn feature_needs(manifest: &Table, names: &BTreeSet<String>) -> bool {
    let keys: BTreeSet<_> = dependency_lists(manifest)
        .into_iter()
        .flat_map(|list| packages_in(list, names))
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
                    && super::husky::stages_files(
                        &super::read_text(repo, &Path::new(USER_HOOKS).join(&name))?,
                        &BTreeMap::new(),
                    ),
            }),
            None => notes.push(format!(
                "{USER_HOOKS}/{name} is not a hook, so it was left out"
            )),
        }
    }
    Ok(commands)
}
