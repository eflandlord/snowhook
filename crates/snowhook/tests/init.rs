mod common;

use common::Repo;
use snowhook_core::config::{Config, HookName};

/// Runs `init` and returns the config it wrote, both parsed and as text.
fn init(files: &[(&str, &str)]) -> (Config, String) {
    let repo = Repo::new();
    for (path, text) in files {
        repo.write(path, text);
    }
    repo.snowhook(&["init"]).expect(0);
    let text = repo.read("snowhook.toml");
    (Config::parse(&text, "snowhook.toml").unwrap(), text)
}

fn names(config: &Config, hook: HookName) -> Vec<&str> {
    let commands = config.hooks.get(&hook).map(|hook| &hook.commands);
    commands
        .into_iter()
        .flatten()
        .map(|command| command.name.as_str())
        .collect()
}

const CARGO: (&str, &str) = ("Cargo.toml", "[package]\nname = \"x\"\n");

#[test]
fn a_rust_project_gets_cargo_checks() {
    let (config, _) = init(&[CARGO, ("crates/a/Cargo.toml", "[package]\nname = \"a\"\n")]);
    assert_eq!(names(&config, HookName::PreCommit), ["rustfmt"]);
    assert_eq!(names(&config, HookName::PrePush), ["clippy", "cargo test"]);
    assert!(config.messages.is_some());
    assert!(!config.pr.body.enabled);
}

#[test]
fn a_javascript_project_gets_the_tools_it_uses() {
    let package = r#"{"devDependencies": {"eslint": "9", "prettier": "3", "typescript": "7"},
        "scripts": {"test": "vitest run"}}"#;
    let (config, text) = init(&[("package.json", package), ("tsconfig.json", "{}")]);
    assert_eq!(names(&config, HookName::PreCommit), ["eslint", "prettier"]);
    assert_eq!(names(&config, HookName::PrePush), ["tsc", "npm test"]);
    assert!(text.contains("npx eslint {staged_files}"), "{text}");
    assert!(!text.contains("cargo"), "{text}");
}

#[test]
fn tools_that_are_not_used_are_not_suggested() {
    let placeholder = r#"{"scripts": {"test": "echo \"Error: no test specified\" && exit 1"}}"#;
    let (config, _) = init(&[
        ("package.json", placeholder),
        ("pyproject.toml", "[project]\nname = \"x\"\n"),
    ]);
    assert!(config.hooks.is_empty());
    assert!(config.messages.is_some());
}

#[test]
fn the_package_manager_comes_from_the_lock_file() {
    let package = r#"{"devDependencies": {"eslint": "9"}, "scripts": {"test": "x"}}"#;
    for (lock, eslint, test) in [
        ("pnpm-lock.yaml", "pnpm exec eslint", "pnpm test"),
        ("yarn.lock", "yarn eslint", "yarn test"),
        ("bun.lock", "bunx eslint", "bun run test"),
        ("package-lock.json", "npx eslint", "npm test"),
    ] {
        let (_, text) = init(&[("package.json", package), (lock, "")]);
        assert!(
            text.contains(&format!("\"{eslint} {{staged_files}}\"")),
            "{lock}: {text}"
        );
        assert!(
            text.contains(&format!("run = \"{test}\"")),
            "{lock}: {text}"
        );
    }
}

#[test]
fn a_python_project_gets_the_tools_it_uses() {
    let project = "[dependency-groups]\ndev = [\"pytest>=8\", \"mypy\", {include-group = \"x\"}]\n[tool.ruff]\nline-length = 100\n";
    let (config, text) = init(&[("pyproject.toml", project), ("uv.lock", "")]);
    assert_eq!(
        names(&config, HookName::PreCommit),
        ["ruff check", "ruff format"]
    );
    assert_eq!(names(&config, HookName::PrePush), ["mypy", "pytest"]);
    assert!(text.contains("uv run ruff check"), "{text}");
    let optional = "[project.optional-dependencies]\ndev = [\"black [jupyter] ~= 26.0\"]\n";
    let (config, text) = init(&[("pyproject.toml", optional)]);
    assert_eq!(names(&config, HookName::PreCommit), ["black"]);
    assert!(text.contains("\"black --check .\""), "{text}");
}

#[test]
fn a_project_in_a_subfolder_runs_there() {
    let package = r#"{"devDependencies": {"eslint": "9"}}"#;
    let (config, _) = init(&[
        CARGO,
        ("web app/package.json", package),
        ("web app/inner/package.json", package),
        ("admin/package.json", package),
    ]);
    let commands = &config.hooks[&HookName::PreCommit].commands;
    let found: Vec<_> = commands
        .iter()
        .map(|command| (command.name.as_str(), command.cwd.as_deref()))
        .collect();
    assert_eq!(
        found,
        [
            ("rustfmt", None),
            ("eslint (admin)", Some("admin")),
            ("eslint (web app)", Some("web app"))
        ]
    );
}

#[test]
fn ignored_folders_and_broken_files_are_skipped() {
    let (config, _) = init(&[
        (".gitignore", "node_modules\n"),
        (
            "node_modules/a/package.json",
            r#"{"devDependencies": {"eslint": "9"}}"#,
        ),
        ("package.json", "{ not json"),
        ("pyproject.toml", "= not toml"),
    ]);
    assert!(config.hooks.is_empty());
}

#[test]
fn it_writes_to_the_root_and_never_overwrites() {
    let repo = Repo::new();
    repo.write("src/a.txt", "");
    let text = repo
        .snowhook_in(&repo.root.join("src"), &["init"])
        .expect(0);
    assert!(text.contains("snowhook install"), "{text}");
    assert!(repo.exists("snowhook.toml"));
    assert!(
        !repo.exists(".git/hooks/commit-msg"),
        "init installs nothing"
    );

    repo.write("snowhook.toml", "# mine\n");
    let text = repo.snowhook(&["init"]).expect(2);
    assert!(text.contains("already"), "{text}");
    assert_eq!(repo.read("snowhook.toml"), "# mine\n");
}

#[test]
fn it_needs_a_repository() {
    let repo = Repo::new();
    let text = repo.snowhook_in(repo.home.path(), &["init"]).expect(2);
    assert!(text.contains("git init"), "{text}");
}

#[test]
fn the_starter_config_installs() {
    let repo = Repo::new();
    repo.write("Cargo.toml", CARGO.1);
    repo.snowhook(&["init"]).expect(0);
    repo.snowhook(&["install"]).expect(0);
    assert!(repo.exists(".git/hooks/pre-commit"));
    assert!(repo.exists(".git/hooks/commit-msg"));
}

#[test]
fn it_points_to_migrate_when_cargo_husky_is_used() {
    let repo = Repo::new();
    repo.write("src/lib.rs", "");
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"x\"\nedition = \"2021\"\n[dev-dependencies]\ncargo-husky = \"1\"\n",
    );
    let text = repo.snowhook(&["init"]).expect(0);
    assert!(text.contains("snowhook migrate"), "{text}");
}

#[test]
fn a_yarn_script_never_replaces_a_tool() {
    let package = r#"{"devDependencies": {"prettier": "3", "eslint": "9"},
        "scripts": {"prettier": "prettier --write ."}}"#;
    let (_, text) = init(&[("package.json", package), ("yarn.lock", "")]);
    assert!(text.contains("\"npx prettier --check"), "{text}");
    assert!(text.contains("\"yarn eslint"), "{text}");
    // With Plug'n'Play there is no node_modules, so npx cannot find it.
    let files = [
        ("package.json", package),
        ("yarn.lock", ""),
        (".pnp.cjs", ""),
    ];
    let (_, text) = init(&files);
    assert!(!text.contains("prettier"), "{text}");
}

#[test]
fn typescript_projects_with_references_are_really_checked() {
    let config = r#"{"files": [], "references": [{"path": "./tsconfig.app.json"}]}"#;
    for (version, expected) in [
        ("~7.1.0", true),
        ("latest", true),
        ("^5.6.2", true),
        ("5.4", false),
    ] {
        let package = format!(r#"{{"devDependencies": {{"typescript": "{version}"}}}}"#);
        let (_, text) = init(&[("package.json", &package), ("tsconfig.json", config)]);
        assert_eq!(
            text.contains("\"npx tsc --build --noEmit\""),
            expected,
            "{text}"
        );
        assert!(!text.contains("tsc --noEmit"), "{text}");
    }
}

#[test]
fn tests_that_wait_for_changes_are_left_out() {
    for script in [
        "react-scripts test",
        "jest --watch",
        "jest --watchAll",
        "ng test",
    ] {
        let package = format!(r#"{{"scripts": {{"test": "{script}"}}}}"#);
        let (config, _) = init(&[("package.json", &package)]);
        assert!(config.hooks.is_empty(), "{script}");
    }
    for script in [
        "jest --watchAll=false",
        "ng test --watch=false",
        "CI=true react-scripts test",
    ] {
        let package = format!(r#"{{"scripts": {{"test": "{script}"}}}}"#);
        let (config, _) = init(&[("package.json", &package)]);
        assert_eq!(names(&config, HookName::PrePush), ["npm test"], "{script}");
    }
}

#[test]
fn a_nested_project_counts_unless_the_one_above_covers_it() {
    let web = (
        "web/package.json",
        r#"{"devDependencies": {"eslint": "9"}}"#,
    );
    let (config, _) = init(&[
        ("package.json", r#"{"devDependencies": {"husky": "9"}}"#),
        web,
    ]);
    assert_eq!(names(&config, HookName::PreCommit), ["eslint (web)"]);
    let (config, _) = init(&[("package.json", r#"{"workspaces": ["web"]}"#), web]);
    assert!(config.hooks.is_empty());
}

#[test]
fn python_tools_are_found_without_a_pyproject_file() {
    let (config, _) = init(&[
        ("setup.py", ""),
        (
            "requirements-dev.txt",
            "# tools\nblack==26.1\n-r other.txt\n",
        ),
        ("mypy.ini", "[mypy]\n"),
        ("pytest.ini", "[pytest]\n"),
    ]);
    assert_eq!(names(&config, HookName::PreCommit), ["black"]);
    assert_eq!(names(&config, HookName::PrePush), ["mypy", "pytest"]);
}

#[test]
fn mypy_keeps_the_files_a_project_chose() {
    let (_, text) = init(&[("pyproject.toml", "[tool.mypy]\nfiles = [\"src\"]\n")]);
    assert!(text.contains("run = \"mypy\""), "{text}");
    let (_, text) = init(&[("mypy.ini", "[mypy]\npackages = a\n")]);
    assert!(text.contains("run = \"mypy\""), "{text}");
    let (_, text) = init(&[("pyproject.toml", "[tool.mypy]\nstrict = true\n")]);
    assert!(text.contains("run = \"mypy .\""), "{text}");
}

#[cfg(unix)]
#[test]
fn a_failed_write_leaves_no_empty_config() {
    let repo = Repo::new();
    let line = format!("trap '' XFSZ; ulimit -f 0; exec '{}' init", common::BIN);
    let output = repo
        .command("sh", &repo.root)
        .args(["-c", &line])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!repo.exists("snowhook.toml"));
}
