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

/// Whether a package.json of this project lists Husky.
pub(crate) fn is_used(repo: &Repo) -> Result<bool> {
    Ok(!packages(repo)?.is_empty())
}

pub(super) fn read(repo: &Repo) -> Result<Found> {
    let mut found = Found::default();
    let mut scripts_seen = BTreeSet::new();
    for package in packages(repo)? {
        if package.major == Some(4) {
            return Err(Error::new(format!(
                "{} uses Husky 4, and `snowhook migrate` reads versions 5 to 9. \
                 Copy the hooks from its settings to snowhook.toml by hand",
                shown(&package.path)
            )));
        }
        let folder = package.path.parent().unwrap_or(Path::new(""));
        let (edit, leftovers) = edit_package(&package)?;
        for hooks in hook_folders(repo, folder, &package.text) {
            for hook in HookName::ALL {
                let path = hooks.join(hook.as_str());
                if repo.root.join(&path).is_file() && scripts_seen.insert(path.clone()) {
                    carry_script(repo, &path, *hook, package.major, &mut found)?;
                }
            }
        }
        found.edits.push(edit);
        found.notes.extend(leftovers);
        found.steps.push(install_step(repo, folder));
    }
    if !found.steps.is_empty() && has_startup_file() {
        found.notes.push(
            "Husky also runs `init.sh` in your own settings folder, and Snowhook does not. \
             If a hook needs it, move those lines into the script"
                .into(),
        );
    }
    Ok(found)
}

struct Package {
    path: PathBuf,
    text: String,
    /// `None` when the version does not start with a number, such as `latest`.
    major: Option<u32>,
}

/// The package.json files of the project that list Husky.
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
        let version = DEPENDENCIES.iter().find_map(|list| {
            let version = object(member(&text, list)?.get())?
                .get(PACKAGE)?
                .get()
                .to_owned();
            Some(version)
        });
        let Some(version) = version else { continue };
        let digits: String = version
            .chars()
            .skip_while(|c| !c.is_ascii_digit())
            .take_while(char::is_ascii_digit)
            .collect();
        packages.push(Package {
            path,
            text,
            major: digits.parse().ok(),
        });
    }
    Ok(packages)
}

/// Husky runs from the root, and takes its folder from there. People also keep it by the package.
fn hook_folders(repo: &Repo, folder: &Path, package: &str) -> Vec<PathBuf> {
    let scripts = member(package, "scripts").and_then(|scripts| object(scripts.get()));
    let named = scripts
        .into_iter()
        .flat_map(BTreeMap::into_values)
        .filter_map(|script| serde_json::from_str::<String>(script.get()).ok())
        .find_map(|script| without_husky(&script)?.folder);
    let folders = named
        .map(PathBuf::from)
        .into_iter()
        .chain([PathBuf::from(".husky"), folder.join(".husky")]);
    folders
        .filter(|folder| repo.root.join(folder).is_dir())
        .take(1)
        .collect()
}

fn carry_script(
    repo: &Repo,
    path: &Path,
    hook: HookName,
    major: Option<u32>,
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
    let loads_husky: Vec<_> = text
        .lines()
        .enumerate()
        .filter(|(_, line)| is_husky_line(line))
        .map(|(index, _)| index + 1)
        .collect();
    let quoted = shlex::try_quote(&name)
        .map_err(|error| Error::new(format!("cannot use the file name {name:?}: {error}")))?;
    let run = if is_old && loads_husky.is_empty() {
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
        stages_files: hook == HookName::PreCommit && stages_files(&text),
    });
    if !loads_husky.is_empty() {
        found.edits.push(Edit {
            path: path.to_owned(),
            changes: loads_husky
                .iter()
                .map(|line| {
                    format!(
                        "{name}:{line}: remove the line that loads husky.sh, a file that only Husky creates"
                    )
                })
                .collect(),
            text: text
                .split_inclusive('\n')
                .filter(|line| !is_husky_line(line))
                .collect(),
        });
    }
    Ok(())
}

/// `. "$(dirname -- "$0")/_/husky.sh"`
fn is_husky_line(line: &str) -> bool {
    let line = line.trim();
    (line.starts_with(". ") || line.starts_with("source ")) && line.contains("_/husky.sh")
}

/// Whether a script seems to change what is staged. These tools do it on purpose.
pub(super) fn stages_files(script: &str) -> bool {
    script
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .any(|line| {
            ["lint-staged", "pretty-quick", "git add"]
                .iter()
                .any(|tool| line.contains(tool))
        })
}

fn has_startup_file() -> bool {
    let folder = |name| {
        std::env::var_os(name)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    };
    folder("XDG_CONFIG_HOME")
        .or_else(|| Some(std::env::home_dir()?.join(".config")))
        .is_some_and(|folder| folder.join("husky/init.sh").is_file())
}

fn install_step(repo: &Repo, folder: &Path) -> String {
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
    format!("Run `{add}`{place}, then `{run} snowhook install`.")
}

/// Takes Husky out of a package.json. Also names the scripts that still use it.
fn edit_package(package: &Package) -> Result<(Edit, Vec<String>)> {
    let path = shown(&package.path);
    let mut text = package.text.clone();
    let mut changes = Vec::new();
    let mut leftovers = Vec::new();
    for list in DEPENDENCIES {
        let Some(entry) = member(&text, list)
            .and_then(|list| object(list.get()))
            .and_then(|list| Some(place_of(&text, list.get(PACKAGE)?)))
        else {
            continue;
        };
        text = without_entry(&text, entry, PACKAGE).unwrap_or_else(|| {
            let list_place = member(&text, list).map(|value| place_of(&text, value));
            list_place
                .and_then(|place| without_entry(&text, place, list))
                .unwrap_or_else(|| text.clone())
        });
        changes.push(format!("{path}: remove husky from {list}"));
    }
    let scripts = member(&package.text, "scripts").and_then(|scripts| object(scripts.get()));
    for (name, value) in scripts.unwrap_or_default() {
        let Ok(script) = serde_json::from_str::<String>(value.get()) else {
            continue;
        };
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
    let mut parts: Vec<(&str, &str)> = Vec::new();
    let (mut separator, mut rest) = ("", script);
    loop {
        let next = ["&&", "||", ";"]
            .iter()
            .filter_map(|mark| Some((rest.find(mark)?, *mark)))
            .min();
        let Some((at, mark)) = next else {
            parts.push((separator, rest.trim()));
            break;
        };
        parts.push((separator, rest[..at].trim()));
        (separator, rest) = (mark, &rest[at + mark.len()..]);
    }
    let folder_of = |part: &str| -> Option<Option<String>> {
        let runners = [
            "npx", "bunx", "npm", "pnpm", "yarn", "exec", "run", "--no", "--",
        ];
        let mut words = part
            .split_whitespace()
            .skip_while(|word| runners.contains(word));
        (words.next() == Some(PACKAGE)).then_some(())?;
        let mut words = words.peekable();
        words.next_if_eq(&"install");
        match (words.next(), words.next()) {
            (None, _) => Some(None),
            (Some(folder), None) if !folder.starts_with(['-', '>', '|']) => {
                Some(Some(folder.trim_matches(['"', '\'']).to_owned()))
            }
            _ => None,
        }
    };
    let (at, folder) = parts
        .iter()
        .enumerate()
        .find_map(|(index, (_, part))| Some((index, folder_of(part)?)))?;
    parts[at].1 = "snowhook install";
    // Husky has to start in the root. Snowhook finds it, and has to start where it is installed.
    let goes_up = |part: &str| {
        part.strip_prefix("cd ")
            .is_some_and(|to| to.trim().split('/').all(|step| matches!(step, ".." | "")))
    };
    if at > 0 && parts[at].0 == "&&" && goes_up(parts[at - 1].1) {
        parts[at].0 = parts[at - 1].0;
        parts.remove(at - 1);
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
        script.push_str(part);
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

/// Removes a member from its object, and one comma. `None` when it is the only one.
fn without_entry(text: &str, value: Range<usize>, name: &str) -> Option<String> {
    let before = text[..value.start].trim_end().strip_suffix(':')?.trim_end();
    let start = before.strip_suffix(&format!("\"{name}\""))?.len();
    let after = text[value.end..].trim_start();
    let range = if let Some(rest) = after.strip_prefix(',') {
        start..text.len() - rest.trim_start().len()
    } else {
        text[..start].trim_end().strip_suffix(',')?.len()..value.end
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
                "snowhook install && tsc",
            ),
            ("cd web && husky", "cd web && snowhook install"),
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
