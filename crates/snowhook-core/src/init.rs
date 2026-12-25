//! Writes a starter config with the tools a project already uses.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value as Json;
use toml::{Table, Value};

use crate::config::{FILE_NAME, HookName};
use crate::error::{Error, Result};
use crate::git::Repo;

/// A command for the starter config.
struct Tool {
    hook: HookName,
    name: String,
    run: String,
    glob: &'static [&'static str],
}

impl Tool {
    fn new(
        hook: HookName,
        name: impl Into<String>,
        run: impl Into<String>,
        glob: &'static [&'static str],
    ) -> Self {
        Tool {
            hook,
            name: name.into(),
            run: run.into(),
            glob,
        }
    }
}

/// Files that mark a Python project.
const PYTHON_FILES: &[&str] = &[
    "pyproject.toml",
    "setup.py",
    "setup.cfg",
    "requirements*.txt",
    "mypy.ini",
    ".mypy.ini",
    "pytest.ini",
    "ruff.toml",
    ".ruff.toml",
];

const RUST: &[&str] = &["**/*.rs", "**/Cargo.toml", "**/Cargo.lock"];
const PYTHON: &[&str] = &["**/*.{py,pyi}"];
const JAVASCRIPT: &[&str] = &["**/*.{js,jsx,mjs,cjs,ts,tsx,mts,cts}"];
const TYPESCRIPT: &[&str] = &["**/*.{ts,tsx,mts,cts}", "**/tsconfig*.json"];

/// The text of a starter config for this repository.
pub fn starter_config(repo: &Repo) -> Result<String> {
    if repo.root.join(FILE_NAME).symlink_metadata().is_ok() {
        return Err(Error::new(format!(
            "there is already a {FILE_NAME} in {}, and it was not changed",
            repo.root.display()
        )));
    }
    let mut tools: Vec<(PathBuf, Tool)> = Vec::new();
    type Detect = fn(&Repo, &Path) -> Vec<Tool>;
    for (files, detect) in [
        (&["Cargo.toml"][..], rust as Detect),
        (PYTHON_FILES, python),
        (&["package.json"], javascript),
    ] {
        // A project covers the folders inside it when it has tools of its own, or lists them.
        let mut covered: Vec<PathBuf> = Vec::new();
        for folder in folders_of(&repo.find_files(files)?) {
            if covered.iter().any(|above| folder.starts_with(above)) {
                continue;
            }
            let found = detect(repo, &folder);
            if !found.is_empty() || has_workspace(&repo.root.join(&folder)) {
                covered.push(folder.clone());
            }
            tools.extend(found.into_iter().map(|tool| (folder.clone(), tool)));
        }
    }
    // Stable, so the order from above is kept within a hook.
    tools.sort_by_key(|(_, tool)| tool.hook);

    let mut text = String::from(
        "# Settings for Snowhook: https://github.com/eflandlord/snowhook\n\
         # Run `snowhook install` after adding or removing a hook.\n",
    );
    for (folder, tool) in &tools {
        let folder = folder.to_string_lossy().replace('\\', "/");
        let name = if folder.is_empty() {
            tool.name.clone()
        } else {
            format!("{} ({folder})", tool.name)
        };
        let _ = write!(text, "\n[[hooks.{}.commands]]\n", tool.hook);
        let _ = writeln!(text, "name = {}", quoted(&name));
        let _ = writeln!(text, "run = {}", quoted(&tool.run));
        match tool.glob {
            [] => {}
            [glob] => {
                let _ = writeln!(text, "glob = {}", quoted(glob));
            }
            globs => {
                let globs: Vec<_> = globs.iter().map(|glob| quoted(glob)).collect();
                let _ = writeln!(text, "glob = [{}]", globs.join(", "));
            }
        }
        if !folder.is_empty() {
            let _ = writeln!(text, "cwd = {}", quoted(&folder));
        }
    }
    if tools.is_empty() {
        text += "\n# Add your own checks like this:\n\
                 # [[hooks.pre-commit.commands]]\n\
                 # name = \"lint\"\n\
                 # run = \"my-linter {staged_files}\"\n\
                 # glob = \"**/*.txt\"\n";
    }
    text += "\n# Commit messages and pull request titles must look like \"feat: add login\".\n\
             [messages]\n\
             \n\
             # Checks for the body of pull requests, done by the GitHub Action.\n\
             # Remove the # from these lines to switch them on.\n\
             # [pr.body]\n\
             # enabled = true\n\
             # required_sections = [\"Summary\", \"Testing\"]\n";
    Ok(text)
}

pub(crate) fn quoted(text: &str) -> String {
    Value::String(text.to_owned()).to_string()
}

/// The folders of these files. A folder comes before those inside it.
fn folders_of(files: &[PathBuf]) -> BTreeSet<PathBuf> {
    files
        .iter()
        .filter_map(|path| path.parent().map(Path::to_owned))
        .collect()
}

/// The folders of these files, without those inside another one.
pub(crate) fn topmost_folders(files: &[PathBuf]) -> Vec<PathBuf> {
    let mut topmost: Vec<PathBuf> = Vec::new();
    for folder in folders_of(files) {
        if !topmost.iter().any(|above| folder.starts_with(above)) {
            topmost.push(folder);
        }
    }
    topmost
}

/// Whether a project lists the projects inside it.
fn has_workspace(dir: &Path) -> bool {
    let contains = |file: &str, text: &str| {
        fs::read_to_string(dir.join(file)).is_ok_and(|found| found.contains(text))
    };
    contains("package.json", "\"workspaces\"")
        || contains("pyproject.toml", "[tool.uv.workspace]")
        || dir.join("pnpm-workspace.yaml").exists()
}

fn rust(_: &Repo, _: &Path) -> Vec<Tool> {
    vec![
        Tool::new(
            HookName::PreCommit,
            "rustfmt",
            "cargo fmt --all -- --check",
            &["**/*.rs"],
        ),
        Tool::new(
            HookName::PrePush,
            "clippy",
            "cargo clippy --workspace --all-targets -- -D warnings",
            RUST,
        ),
        Tool::new(
            HookName::PrePush,
            "cargo test",
            "cargo test --workspace",
            &[],
        ),
    ]
}

fn python(repo: &Repo, folder: &Path) -> Vec<Tool> {
    let dir = repo.root.join(folder);
    let text = fs::read_to_string(dir.join("pyproject.toml")).unwrap_or_default();
    let project: Table = text.parse().unwrap_or_default();
    let mut packages = BTreeSet::new();
    for path in [
        &["project", "dependencies"][..],
        &["project", "optional-dependencies"],
        &["dependency-groups"],
        &["tool", "uv", "dev-dependencies"],
        &["tool", "pdm", "dev-dependencies"],
        &["tool", "poetry"],
    ] {
        let mut value = project.get(path[0]);
        for key in &path[1..] {
            value = value.and_then(|value| value.get(key));
        }
        if let Some(value) = value {
            collect_packages(value, &mut packages);
        }
    }
    for file in fs::read_dir(&dir).into_iter().flatten().flatten() {
        let name = file.file_name().to_string_lossy().into_owned();
        if name.starts_with("requirements") && name.ends_with(".txt") {
            let text = fs::read_to_string(file.path()).unwrap_or_default();
            packages.extend(text.lines().map(package_name));
        }
    }
    let settings = project.get("tool").and_then(Value::as_table);
    let setup = fs::read_to_string(dir.join("setup.cfg")).unwrap_or_default();
    let has_any = |files: &[&str]| files.iter().any(|file| dir.join(file).exists());
    let uses = |tool: &str| {
        packages.contains(tool) || settings.is_some_and(|settings| settings.contains_key(tool))
    };
    let ruff = uses("ruff") || has_any(&["ruff.toml", ".ruff.toml"]);
    let mypy = uses("mypy") || has_any(&["mypy.ini", ".mypy.ini"]) || setup.contains("[mypy]");
    let pytest = uses("pytest") || has_any(&["pytest.ini"]) || setup.contains("[tool:pytest]");

    let locks = [
        ("uv.lock", "uv run "),
        ("poetry.lock", "poetry run "),
        ("pdm.lock", "pdm run "),
    ];
    let start = find_lock(repo, folder, &locks).unwrap_or_default();
    let mut tools = Vec::new();
    let mut add = |hook, name: &str, run: &str, glob| {
        tools.push(Tool::new(hook, name, format!("{start}{run}"), glob));
    };
    if ruff {
        let check = "ruff check --force-exclude {staged_files}";
        add(HookName::PreCommit, "ruff check", check, PYTHON);
    }
    if uses("black") {
        // Black checks a file it was given by name even when the project excludes it.
        add(HookName::PreCommit, "black", "black --check .", PYTHON);
    } else if ruff {
        let check = "ruff format --check --force-exclude {staged_files}";
        add(HookName::PreCommit, "ruff format", check, PYTHON);
    }
    if mypy {
        let chosen = ["files", "packages", "modules"];
        let in_pyproject = settings
            .and_then(|settings| settings.get("mypy"))
            .is_some_and(|mypy| chosen.iter().any(|key| mypy.get(key).is_some()));
        let in_ini = ["mypy.ini", ".mypy.ini", "setup.cfg"].iter().any(|file| {
            let text = fs::read_to_string(dir.join(file)).unwrap_or_default();
            let mut keys = text.lines().filter_map(|line| line.split_once('='));
            keys.any(|(key, _)| chosen.contains(&key.trim()))
        });
        let run = if in_pyproject || in_ini {
            "mypy"
        } else {
            "mypy ."
        };
        add(HookName::PrePush, "mypy", run, PYTHON);
    }
    if pytest {
        add(HookName::PrePush, "pytest", "pytest", &[]);
    }
    tools
}

/// The name in a requirement such as `Ruff[extra] >= 0.5`.
fn package_name(requirement: &str) -> String {
    let name = requirement.trim_start();
    let end = name.find(|c: char| !(c.is_ascii_alphanumeric() || "-_.".contains(c)));
    name[..end.unwrap_or(name.len())].to_lowercase()
}

/// Finds package names in lists such as `["ruff>=0.5"]`, and in Poetry's tables such as
/// `dependencies = { ruff = "*" }`, at any depth.
fn collect_packages(value: &Value, packages: &mut BTreeSet<String>) {
    match value {
        Value::String(requirement) => {
            packages.insert(package_name(requirement));
        }
        Value::Array(list) => list
            .iter()
            .for_each(|value| collect_packages(value, packages)),
        Value::Table(table) => {
            for (key, value) in table {
                packages.insert(key.to_lowercase());
                collect_packages(value, packages);
            }
        }
        _ => {}
    }
}

fn javascript(repo: &Repo, folder: &Path) -> Vec<Tool> {
    let dir = repo.root.join(folder);
    let text = fs::read_to_string(dir.join("package.json")).unwrap_or_default();
    let package: Json = serde_json::from_str(&text).unwrap_or_default();
    let version = |name: &str| {
        ["dependencies", "devDependencies"]
            .iter()
            .find_map(|list| package[list][name].as_str())
    };
    let uses = |name: &str| version(name).is_some();
    let locks = [
        ("pnpm-lock.yaml", ("pnpm exec", "pnpm test")),
        ("yarn.lock", ("yarn", "yarn test")),
        ("bun.lock", ("bunx", "bun run test")),
        ("bun.lockb", ("bunx", "bun run test")),
    ];
    let (start, test) = find_lock(repo, folder, &locks).unwrap_or(("npx", "npm test"));
    let mut tools = Vec::new();
    let mut add = |hook, name: &str, run: &str, glob| {
        // `yarn eslint` prefers a script with that name, which may change files.
        let start = if start == "yarn" && package["scripts"][name].is_string() {
            if find_lock(repo, folder, &[(".pnp.cjs", ())]).is_some() {
                return;
            }
            "npx"
        } else {
            start
        };
        tools.push(Tool::new(hook, name, format!("{start} {run}"), glob));
    };
    if uses("eslint") {
        add(
            HookName::PreCommit,
            "eslint",
            "eslint {staged_files}",
            JAVASCRIPT,
        );
    }
    if uses("prettier") {
        let check = "prettier --check --ignore-unknown {staged_files}";
        add(HookName::PreCommit, "prettier", check, &[]);
    }
    if uses("@biomejs/biome") {
        let check =
            "biome check --no-errors-on-unmatched --files-ignore-unknown=true {staged_files}";
        add(HookName::PreCommit, "biome", check, &[]);
    }
    if let Some(version) = version("typescript")
        && let Ok(config) = fs::read_to_string(dir.join("tsconfig.json"))
    {
        // With references, plain `tsc` skips the projects they point to and always passes.
        if !config.contains("\"references\"") {
            add(HookName::PrePush, "tsc", "tsc --noEmit", TYPESCRIPT);
        } else if is_at_least(version, (5, 6)) {
            add(HookName::PrePush, "tsc", "tsc --build --noEmit", TYPESCRIPT);
        }
    }
    // `npm init` writes a test script that only prints an error.
    let script = package["scripts"]["test"].as_str().unwrap_or_default();
    if !script.is_empty() && !script.contains("no test specified") && !waits(script) {
        tools.push(Tool::new(HookName::PrePush, test, test, &[]));
    }
    tools
}

/// Whether a test script keeps running to wait for changes, which would hang a hook.
fn waits(script: &str) -> bool {
    let words: Vec<_> = script.split_whitespace().collect();
    let has = |word: &str| words.contains(&word);
    if ["--watch=false", "--watchAll=false", "--no-watch", "CI=true"]
        .into_iter()
        .any(has)
    {
        return false;
    }
    let starts = |program, argument| words.windows(2).any(|pair| pair == [program, argument]);
    has("--watch") || has("--watchAll") || starts("react-scripts", "test") || starts("ng", "test")
}

/// Whether a version range such as `^5.6.2` starts at this version. Words such as `latest` do.
fn is_at_least(range: &str, wanted: (u32, u32)) -> bool {
    let start = range.trim_start_matches(|c: char| !c.is_ascii_digit());
    let mut parts = start.split('.').map(|part| part.parse().ok());
    let Some(Some(major)) = parts.next() else {
        return true;
    };
    (major, parts.next().flatten().unwrap_or(0)) >= wanted
}

/// Looks for one of these lock files in the folder and those above it, up to the root.
fn find_lock<T: Copy>(repo: &Repo, folder: &Path, locks: &[(&str, T)]) -> Option<T> {
    folder.ancestors().find_map(|folder| {
        let dir = repo.root.join(folder);
        locks
            .iter()
            .find(|(file, _)| dir.join(file).exists())
            .map(|(_, found)| *found)
    })
}
