//! Reads a Husky setup, versions 5 to 9.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

use serde_json::value::RawValue;

use super::{Carried, Edit, Found, read_text, shown};
use crate::config::HookName;
use crate::error::{Error, Result};
use crate::git::Repo;
use crate::install::is_executable;

const PACKAGE: &str = "husky";
const DEPENDENCIES: [&str; 3] = ["dependencies", "devDependencies", "optionalDependencies"];
const STAGES: [&str; 6] = [
    "lint-staged",
    "nano-staged",
    "pretty-quick",
    "git add",
    "git stage",
    "git update-index",
];

pub(super) type Scripts = BTreeMap<String, String>;

/// Whether a package.json of this project lists Husky.
pub(crate) fn is_used(repo: &Repo) -> Result<bool> {
    Ok(packages(repo)?.iter().any(|package| package.lists_husky()))
}

/// The folder with the person's scripts, when `hooks_path` is a folder that Husky gave to Git.
pub(crate) fn folder(repo: &Repo, hooks_path: &str) -> Option<PathBuf> {
    let given = repo.root.join(hooks_path);
    let folder = match given.parent() {
        Some(parent) if given.ends_with("_") => parent,
        _ => &given,
    };
    // Someone may also have named a folder `.husky` without ever using Husky.
    let has = |name: &str| folder.join("_").join(name).is_file();
    (given.ends_with(".husky/_") || has("husky.sh") || has("h")).then(|| folder.to_owned())
}

/// Git has these hooks too, and Snowhook does not. Husky 5 to 8 lets Git run them.
pub(crate) const OTHER_HOOKS: [&str; 9] = [
    "fsmonitor-watchman",
    "post-index-change",
    "post-receive",
    "post-update",
    "pre-receive",
    "proc-receive",
    "push-to-checkout",
    "reference-transaction",
    "update",
];

/// `replaces_hooks` says that hooks of another tool are in the way of `snowhook install`.
pub(super) fn read(repo: &Repo, replaces_hooks: bool) -> Result<Found> {
    let mut found = Found::default();
    let packages = packages(repo)?;
    let mut scripts_seen = BTreeSet::new();
    let root_scripts = scripts(&read_text(repo, Path::new("package.json")).unwrap_or_default());
    for package in packages.iter().filter(|package| package.lists_husky()) {
        let major = package.major();
        if let Some(major @ ..5) = major {
            return Err(Error::new(format!(
                "{} uses Husky {major}, and `snowhook migrate` reads versions 5 to 9. \
                 Copy the hooks from its settings to snowhook.toml by hand",
                shown(&package.path)
            )));
        }
        let folder = package.folder();
        let mut commands = root_scripts.clone();
        commands.extend(scripts(&package.text));
        for hooks in hook_folders(repo, package, &packages)? {
            for hook in HookName::ALL {
                let path = hooks.join(hook.as_str());
                if repo.root.join(&path).is_file() && scripts_seen.insert(path.clone()) {
                    carry_script(repo, &path, *hook, major, &commands, &mut found)?;
                }
            }
            let others = OTHER_HOOKS.iter().map(|hook| hooks.join(hook));
            for path in others.filter(|_| major.is_some_and(|major| major < 9)) {
                let is_run =
                    repo.root.join(&path).is_file() && is_executable(&repo.root.join(&path));
                if is_run && scripts_seen.insert(path.clone()) {
                    found.notes.push(format!(
                        "{} was left out and stops running, because Snowhook does not have that hook",
                        shown(&path)
                    ));
                }
            }
        }
        found.steps.push(install_step(repo, folder, replaces_hooks));
        let has_pnp = |folder: &Path| repo.root.join(folder).join(".pnp.cjs").is_file();
        if has_pnp(folder) || has_pnp(Path::new("")) {
            found.notes.push(
                "this project uses Yarn Plug'n'Play, which makes no node_modules folder, so the hooks cannot find Snowhook there. \
                 Put `nodeLinker: node-modules` in .yarnrc.yml, or have everyone install Snowhook on their computer"
                    .into(),
            );
        }
    }
    if found.steps.is_empty() {
        return Ok(found);
    }
    for package in &packages {
        let (edit, leftovers) = edit_package(package)?;
        if !edit.changes.is_empty() {
            found.edits.push(edit);
        }
        found.notes.extend(leftovers);
    }
    for file in startup_files() {
        found.notes.push(format!(
            "Husky can also run {}, and Snowhook does not. \
             If a hook needs it, move those lines into the script",
            shown(&file)
        ));
    }
    Ok(found)
}

/// A package.json that mentions Husky.
struct Package {
    path: PathBuf,
    text: String,
}

impl Package {
    fn folder(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new(""))
    }

    fn lists_husky(&self) -> bool {
        listed_version(&self.text).is_some()
    }

    /// `None` when the version does not start with a number, such as `latest`.
    fn major(&self) -> Option<u32> {
        let version = listed_version(&self.text)?;
        let digits: String = version
            .chars()
            .skip_while(|c| !c.is_ascii_digit())
            .take_while(char::is_ascii_digit)
            .collect();
        digits.parse().ok()
    }

    /// The folder that a script gives to Husky. Husky takes it from the root.
    fn named_folder(&self) -> Option<PathBuf> {
        scripts(&self.text)
            .into_values()
            .find_map(|script| without_husky(&script)?.folder)
            .map(PathBuf::from)
    }
}

fn listed_version(package: &str) -> Option<String> {
    DEPENDENCIES.iter().find_map(|list| {
        let dependencies = object(member(package, list)?.get())?;
        Some(dependencies.get(PACKAGE)?.get().to_owned())
    })
}

/// The commands of a package.json by name.
fn scripts(package: &str) -> Scripts {
    member(package, "scripts")
        .and_then(|scripts| object(scripts.get()))
        .into_iter()
        .flatten()
        .filter_map(|(name, script)| Some((name, serde_json::from_str(script.get()).ok()?)))
        .collect()
}

fn packages(repo: &Repo) -> Result<Vec<Package>> {
    let mut packages = Vec::new();
    for path in repo.find_files(&["package.json"])? {
        if path.iter().any(|folder| folder == "node_modules") {
            continue;
        }
        // Someone else's test data may not even be text.
        let Ok(text) = read_text(repo, &path) else {
            continue;
        };
        if !text.contains(PACKAGE) {
            continue;
        }
        if object(&text).is_none() {
            return Err(Error::new(format!(
                "cannot read {}, which mentions Husky, because it is not valid JSON. Nothing was changed",
                shown(&path)
            )));
        }
        packages.push(Package { path, text });
    }
    Ok(packages)
}

/// Where the hooks of `package` are, relative to the root.
fn hook_folders(repo: &Repo, package: &Package, all: &[Package]) -> Result<Vec<PathBuf>> {
    let exists = |folder: &PathBuf| repo.root.join(folder).is_dir();
    let used_by_git = repo
        .hooks_path_settings()
        .last()
        .and_then(|(_, value)| folder(repo, value))
        .and_then(|folder| Some(folder.strip_prefix(&repo.root).ok()?.to_owned()));
    let certain: Vec<_> = [package.named_folder(), used_by_git]
        .into_iter()
        .flatten()
        .filter(exists)
        .collect();
    if !certain.is_empty() {
        return Ok(certain);
    }
    [PathBuf::from(".husky"), package.folder().join(".husky")]
        .into_iter()
        .chain(all.iter().filter_map(Package::named_folder))
        .find(exists)
        .map(|folder| vec![folder])
        .ok_or_else(|| {
            Error::new(format!(
                "{} lists Husky, but there is no .husky folder and Git uses no other folder of Husky. Nothing was changed.\n\
                 If its scripts are elsewhere, run the script that starts Husky, and then `snowhook migrate` again.\n\
                 If this project has no hooks, remove husky from that file and run `snowhook init`",
                shown(&package.path)
            ))
        })
}

fn carry_script(
    repo: &Repo,
    path: &Path,
    hook: HookName,
    major: Option<u32>,
    scripts: &Scripts,
    found: &mut Found,
) -> Result<()> {
    let text = read_text(repo, path)?;
    let name = shown(path);
    let is_old = major.is_some_and(|major| major < 9);
    // Husky 9 starts the scripts itself. Before that, Git did.
    if is_old && !is_executable(&repo.root.join(path)) {
        found
            .notes
            .push(format!("{name} is not executable, so it was left out"));
        return Ok(());
    }
    let mut loads_husky = false;
    let mut changes = Vec::new();
    let mut new_text = String::new();
    for (index, line) in text.split_inclusive('\n').enumerate() {
        let number = index + 1;
        let Some(load) = HuskyLine::parse(line) else {
            new_text.push_str(line);
            continue;
        };
        loads_husky = true;
        match load {
            HuskyLine::Only => changes.push(format!(
                "{name}:{number}: remove the line that loads husky.sh, a file that only Husky creates"
            )),
            HuskyLine::Before(rest) => {
                changes.push(format!(
                    "{name}:{number}: remove the part that loads husky.sh, a file that only Husky creates"
                ));
                new_text.push_str(rest);
            }
            HuskyLine::Unclear => {
                found.notes.push(format!(
                    "line {number} of {name} still loads husky.sh, a file that only Husky creates. \
                     Take that out by hand, because Snowhook cannot edit that line"
                ));
                new_text.push_str(line);
            }
        }
    }
    let quoted = shlex::try_quote(&name)
        .map_err(|error| Error::new(format!("cannot use the file name {name:?}: {error}")))?;
    let run = if is_old && !loads_husky {
        format!("./{quoted} {{hook_args}}")
    } else {
        // This is how Husky starts them.
        format!("PATH=\"node_modules/.bin:$PATH\" sh -e {quoted} {{hook_args}}")
    };
    found.commands.push(Carried {
        hook,
        name: name.clone(),
        run,
        shell: true,
        stages_files: hook == HookName::PreCommit && stages_files(&text, scripts),
    });
    if text.contains("/dev/tty") {
        found.notes.push(format!(
            "{name} uses the terminal (/dev/tty). Snowhook runs commands without one, so this script will fail. \
             Take that part out of the hook"
        ));
    }
    if !changes.is_empty() {
        found.edits.push(Edit {
            path: path.to_owned(),
            changes,
            text: new_text,
        });
    }
    Ok(())
}

/// A line that loads husky.sh, such as `. "$(dirname -- "$0")/_/husky.sh"`.
enum HuskyLine<'a> {
    /// It does nothing else.
    Only,
    /// This comes after it, on the same line.
    Before(&'a str),
    /// It cannot be taken out safely.
    Unclear,
}

impl<'a> HuskyLine<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        const FILE: &str = "_/husky.sh";
        let start = line.trim_start();
        let end = start.find(FILE).filter(|_| !start.starts_with('#'))? + FILE.len();
        if !start.starts_with(". ") && !start.starts_with("source ") {
            return Some(HuskyLine::Unclear);
        }
        let rest = start[end..].trim_start_matches(['"', '\'']).trim_start();
        let after = rest.strip_prefix("&&").or_else(|| rest.strip_prefix(';'));
        Some(match after.map(str::trim_start) {
            _ if rest.is_empty() || rest.starts_with('#') => HuskyLine::Only,
            Some("") => HuskyLine::Only,
            Some(after) => HuskyLine::Before(after),
            None => HuskyLine::Unclear,
        })
    }
}

/// Whether a script seems to change what is staged. These tools do it on purpose. Scripts often
/// start them with `npm run`, so `scripts` are those of the package.
pub(super) fn stages_files(script: &str, scripts: &Scripts) -> bool {
    let mut seen = BTreeSet::new();
    let mut waiting = vec![script];
    while let Some(script) = waiting.pop() {
        for line in script.lines().map(str::trim_start) {
            if line.starts_with('#') {
                continue;
            }
            if STAGES.iter().any(|tool| line.contains(tool)) {
                return true;
            }
            for command in line.split(['&', '|', ';']) {
                let mut words = command
                    .split_whitespace()
                    .skip_while(|word| !["npm", "yarn", "pnpm", "bun"].contains(word));
                let called = words.find_map(|word| scripts.get_key_value(word));
                if let Some((name, script)) = called
                    && seen.insert(name)
                {
                    waiting.push(script);
                }
            }
        }
    }
    false
}

/// What Husky reads from the person's own settings. Older versions use the first one.
fn startup_files() -> Vec<PathBuf> {
    let home = std::env::home_dir();
    let settings = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(home.as_ref()?.join(".config")));
    [
        home.map(|home| home.join(".huskyrc")),
        settings.map(|settings| settings.join("husky/init.sh")),
    ]
    .into_iter()
    .flatten()
    .filter(|file| file.is_file())
    .collect()
}

fn install_step(repo: &Repo, folder: &Path, replaces_hooks: bool) -> String {
    let has = |name: &str| {
        [folder, Path::new("")]
            .iter()
            .any(|folder| repo.root.join(folder).join(name).is_file())
    };
    let (add, run) = if has("pnpm-lock.yaml") {
        if repo.root.join(folder).join("pnpm-workspace.yaml").is_file() {
            ("pnpm add -D -w snowhook", "pnpm exec")
        } else {
            ("pnpm add -D snowhook", "pnpm exec")
        }
    } else if has("yarn.lock") {
        ("yarn add -D snowhook", "yarn")
    } else if has("bun.lock") || has("bun.lockb") {
        ("bun add -d snowhook", "bunx")
    } else {
        ("npm install -D snowhook", "npx")
    };
    let place = if folder.as_os_str().is_empty() {
        String::new()
    } else {
        format!(" in {}", shown(folder))
    };
    let force = if replaces_hooks {
        " --force`. It backs up the hooks from cargo-husky"
    } else {
        "`"
    };
    format!("Run `{add}`{place}, then `{run} snowhook install{force}.")
}

/// Takes one entry for Husky out of a list of dependencies, and the list if it is then empty.
fn without_husky_in(text: &str, list: &str) -> Option<String> {
    let place = place_of(text, object(member(text, list)?.get())?.get(PACKAGE)?);
    let text = without_entry(text, place, PACKAGE)?;
    let rest = member(&text, list)?;
    if object(rest.get())?.is_empty() {
        return without_entry(&text, place_of(&text, rest), list);
    }
    Some(text)
}

/// Takes Husky out of a package.json. Also names the scripts that still use it.
fn edit_package(package: &Package) -> Result<(Edit, Vec<String>)> {
    let path = shown(&package.path);
    let mut text = package.text.clone();
    let mut changes = Vec::new();
    let mut leftovers = Vec::new();
    for list in DEPENDENCIES {
        let mut is_changed = false;
        // The same name can be there twice.
        while let Some(shorter) = without_husky_in(&text, list) {
            text = shorter;
            is_changed = true;
        }
        if is_changed {
            changes.push(format!("{path}: remove husky from {list}"));
        }
    }
    if listed_version(&text).is_some() {
        leftovers.push(format!(
            "remove husky from {path} by hand, because Snowhook cannot edit that line"
        ));
    }
    for (name, script) in scripts(&package.text) {
        if let Some(change) = without_husky(&script) {
            let place = member(&text, "scripts")
                .and_then(|scripts| object(scripts.get()))
                .and_then(|scripts| Some(place_of(&text, scripts.get(&name)?)));
            if let Some(place) = place {
                let new = serde_json::to_string(&change.script)
                    .map_err(|error| Error::new(error.to_string()))?;
                text.replace_range(place, &new);
                changes.push(format!(
                    "{path}: change the script `{name}` to `{}`",
                    change.script
                ));
                let mut words = change.script.split_whitespace();
                if words.any(|word| word == PACKAGE || word.ends_with("/husky")) {
                    leftovers.push(format!(
                        "the script `{name}` in {path} still mentions Husky: `{}`. Take that part out",
                        change.script
                    ));
                }
            }
        } else if script.contains(PACKAGE) {
            leftovers.push(format!(
                "the script `{name}` in {path} still uses Husky: `{script}`. Make it run `snowhook install` instead"
            ));
        }
    }
    let edit = Edit {
        path: package.path.clone(),
        changes,
        text,
    };
    Ok((edit, leftovers))
}

struct Change {
    script: String,
    /// The hooks folder that was given to Husky, relative to the root.
    folder: Option<String>,
}

/// The script with `snowhook install` in place of `husky` or `husky install`.
fn without_husky(script: &str) -> Option<Change> {
    // Each part keeps the separator in front of it.
    let mut parts: Vec<(&str, String)> = Vec::new();
    let (mut separator, mut rest) = ("", script);
    loop {
        let next = ["&&", "||", ";"]
            .iter()
            .filter_map(|mark| Some((rest.find(mark)?, *mark)))
            .min();
        let Some((at, mark)) = next else {
            parts.push((separator, rest.trim().to_owned()));
            break;
        };
        parts.push((separator, rest[..at].trim().to_owned()));
        (separator, rest) = (mark, &rest[at + mark.len()..]);
    }
    // The folder, and where the output goes.
    let arguments_of = |part: &str| -> Option<(Option<String>, String)> {
        let runners = [
            "npx", "bunx", "npm", "pnpm", "yarn", "exec", "run", "--no", "--",
        ];
        let mut words = part
            .split_whitespace()
            .skip_while(|word| runners.contains(word));
        (words.next() == Some(PACKAGE)).then_some(())?;
        let mut words = words.peekable();
        words.next_if_eq(&"install");
        let words: Vec<_> = words.collect();
        let redirect = words.iter().position(|word| word.contains('>'));
        let (words, output) = words.split_at(redirect.unwrap_or(words.len()));
        let folder = match words {
            [] => None,
            [folder] if !folder.starts_with(['-', '|', '&', '<']) => {
                Some(folder.trim_matches(['"', '\'']).to_owned())
            }
            _ => return None,
        };
        Some((folder, output.join(" ")))
    };
    let (at, (folder, output)) = parts
        .iter()
        .enumerate()
        .find_map(|(index, (_, part))| Some((index, arguments_of(part)?)))?;
    parts[at].1 = format!("snowhook install {output}").trim_end().to_owned();
    // Husky has to start in the root. Snowhook finds it, and has to start where it is installed.
    let goes_up = |part: &str| {
        part.strip_prefix("cd ")
            .is_some_and(|to| to.trim().split('/').all(|step| matches!(step, ".." | "")))
    };
    if at > 0 && parts[at].0 == "&&" && goes_up(&parts[at - 1].1) {
        parts[at].0 = parts[at - 1].0;
        let (_, up) = parts.remove(at - 1);
        // What follows still needs that folder. A part after `||` only runs when something failed.
        let next = (at..parts.len()).find(|index| parts[*index].0 != "||");
        if let Some(next) = next {
            parts.insert(next, (parts[next].0, up));
        }
    }
    let mut script = String::new();
    for (separator, part) in parts {
        match separator {
            "" => {}
            ";" => script.push_str("; "),
            _ => {
                script.push(' ');
                script.push_str(separator);
                script.push(' ');
            }
        }
        script.push_str(&part);
    }
    Some(Change { script, folder })
}

type Object<'a> = BTreeMap<String, &'a RawValue>;

/// The members of a JSON object. The values are slices of `text`, so their place is known.
fn object(text: &str) -> Option<Object<'_>> {
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

fn member<'a>(text: &'a str, name: &str) -> Option<&'a RawValue> {
    object(text)?.remove(name)
}

/// Where `value`, a slice of `text`, is in it.
fn place_of(text: &str, value: &RawValue) -> Range<usize> {
    let start = value.get().as_ptr() as usize - text.as_ptr() as usize;
    start..start + value.get().len()
}

/// Removes a member from its object, and one comma.
fn without_entry(text: &str, value: Range<usize>, name: &str) -> Option<String> {
    let before = text[..value.start].trim_end().strip_suffix(':')?.trim_end();
    let start = before.strip_suffix(&format!("\"{name}\""))?.len();
    let after = text[value.end..].trim_start();
    let range = if let Some(rest) = after.strip_prefix(',') {
        start..text.len() - rest.trim_start().len()
    } else if let Some(before) = text[..start].trim_end().strip_suffix(',') {
        before.len()..value.end
    } else {
        // It is the only one, so only the braces stay.
        text[..start].trim_end().len()..text.len() - after.len()
    };
    let mut text = text.to_owned();
    text.replace_range(range, "");
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::without_husky;

    #[test]
    fn scripts_that_set_up_husky_set_up_snowhook() {
        for (old, new) in [
            ("husky", "snowhook install"),
            ("husky install", "snowhook install"),
            ("npx husky install", "snowhook install"),
            ("husky || true", "snowhook install || true"),
            ("is-ci || husky install", "is-ci || snowhook install"),
            (
                "husky && npm run build",
                "snowhook install && npm run build",
            ),
            ("npm run build; husky", "npm run build; snowhook install"),
            ("cd .. && husky install web/.husky", "snowhook install"),
            (
                "cd ../.. && husky a/b/.husky && tsc",
                "snowhook install && cd ../.. && tsc",
            ),
            (
                "cd .. && husky web/.husky || true",
                "snowhook install || true",
            ),
            (
                "cd .. && husky web/.husky || true; node gen.js && cd web",
                "snowhook install || true; cd ..; node gen.js && cd web",
            ),
            ("cd web && husky", "cd web && snowhook install"),
            (
                "husky 2>/dev/null || true",
                "snowhook install 2>/dev/null || true",
            ),
            ("husky .husky > log 2>&1", "snowhook install > log 2>&1"),
        ] {
            assert_eq!(
                without_husky(old).map(|change| change.script).as_deref(),
                Some(new)
            );
        }
        for other in [
            "node .husky/install.mjs",
            "husky add x y",
            "husky-init",
            "husky &",
            "tsc",
            "",
        ] {
            assert!(without_husky(other).is_none(), "{other}");
        }
        let folder = |script| without_husky(script).unwrap().folder;
        assert_eq!(
            folder("cd .. && husky install web/.husky").as_deref(),
            Some("web/.husky")
        );
        assert_eq!(folder("husky install"), None);
    }
}
