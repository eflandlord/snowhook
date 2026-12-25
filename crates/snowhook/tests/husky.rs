//! Moving a project from Husky, and what `install` does in a clone that Husky set up.

mod common;

use common::Repo;
use snowhook_core::config::{Config, HookName};

const PACKAGE: &str = r#"{
  "name": "x",
  "scripts": {
    "test": "jest",
    "prepare": "husky"
  },
  "devDependencies": {
    "husky": "^9.1.7",
    "jest": "^30.0.0"
  }
}
"#;

const LOADS_HUSKY: &str = "#!/usr/bin/env sh\n. \"$(dirname -- \"$0\")/_/husky.sh\"\n\n";

/// What `husky` 9 leaves in a clone.
fn with_husky_9() -> Repo {
    let repo = Repo::new();
    repo.write("package.json", PACKAGE);
    repo.write(".gitignore", "node_modules\n");
    repo.write(".husky/_/.gitignore", "*");
    repo.write_script(
        ".husky/_/pre-commit",
        "#!/usr/bin/env sh\n. \"$(dirname \"$0\")/h\"",
    );
    repo.write(".husky/_/h", "echo husky-ran\n");
    repo.git(&["config", "core.hooksPath", ".husky/_"]);
    repo
}

/// What `husky install` leaves in a clone in versions 5 to 8.
fn with_husky_8() -> Repo {
    let repo = Repo::new();
    repo.write(
        "package.json",
        &PACKAGE
            .replace("^9.1.7", "^8.0.3")
            .replace("\"husky\"\n", "\"husky install\"\n"),
    );
    repo.write(".husky/_/.gitignore", "*");
    repo.write(".husky/_/husky.sh", "echo husky-ran\n");
    repo.git(&["config", "core.hooksPath", ".husky"]);
    repo
}

fn config(repo: &Repo) -> Config {
    Config::parse(&repo.read("snowhook.toml"), "snowhook.toml").unwrap()
}

fn hooks_path(repo: &Repo) -> String {
    repo.git_in(&repo.root, &["config", "--get", "core.hooksPath"])
        .text
        .trim()
        .to_owned()
}

#[test]
fn a_husky_9_project_is_previewed_then_moved() {
    let repo = with_husky_9();
    // Husky runs the script with `sh -e`, and with the programs of node_modules on the PATH.
    let script = "my-check\nfalse\necho not-reached\n";
    repo.write(".husky/pre-commit", script);
    repo.write(".husky/commit-msg", "echo \"message: $(cat \"$1\")\"\n");
    repo.write(".husky/notes.md", "text");
    repo.write_script(
        "node_modules/.bin/my-check",
        "#!/bin/sh\necho my-check-ran\n",
    );

    let text = repo.snowhook(&["migrate"]).expect(0);
    for part in [
        "package.json",
        "snowhook install",
        "--write",
        ".husky/pre-commit",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!repo.exists("snowhook.toml"));
    assert_eq!(repo.read("package.json"), PACKAGE);

    let text = repo.snowhook(&["migrate", "--write"]).expect(0);
    assert!(text.contains("npm install"), "{text}");
    assert_eq!(
        repo.read("package.json"),
        PACKAGE
            .replace("    \"husky\": \"^9.1.7\",\n", "")
            .replace("\"husky\"", "\"snowhook install\"")
    );
    assert_eq!(repo.read(".husky/pre-commit"), script);
    assert_eq!(
        config(&repo).hooks.keys().collect::<Vec<_>>(),
        [&HookName::PreCommit, &HookName::CommitMsg]
    );
    assert!(config(&repo).messages.is_none());

    let text = repo.snowhook(&["install"]).expect(0);
    assert!(text.contains("core.hooksPath"), "{text}");
    assert_eq!(hooks_path(&repo), "");
    let run = repo.git_in(&repo.root, &["commit", "--allow-empty", "-m", "x"]);
    assert_ne!(run.code, 0, "{}", run.text);
    assert!(run.text.contains("my-check-ran"), "{}", run.text);
    for part in ["not-reached", "husky-ran"] {
        assert!(!run.text.contains(part), "{part}: {}", run.text);
    }
    repo.write("message", "hello there");
    let text = repo
        .snowhook(&["run", "commit-msg", "-v", "--", "message"])
        .expect(0);
    assert!(text.contains("message: hello there"), "{text}");
}

#[test]
fn scripts_from_husky_8_work_without_husky() {
    let repo = with_husky_8();
    repo.write_script(
        ".husky/pre-commit",
        &format!("{LOADS_HUSKY}echo mine-ran\nfalse\necho not-reached\n"),
    );
    // Without the line that loads Husky, Git starts the script itself.
    repo.write_script(".husky/pre-push", "#!/bin/sh\nfalse\necho went-on\n");
    let text = repo.snowhook(&["migrate"]).expect(0);
    assert!(text.contains("husky.sh"), "{text}");
    repo.snowhook(&["migrate", "--write"]).expect(0);
    assert_eq!(
        repo.read(".husky/pre-commit"),
        "#!/usr/bin/env sh\n\necho mine-ran\nfalse\necho not-reached\n"
    );
    assert!(
        repo.read("package.json")
            .contains("\"prepare\": \"snowhook install\"")
    );

    // A new clone has no .husky/_ folder.
    std::fs::remove_dir_all(repo.root.join(".husky/_")).unwrap();
    repo.snowhook(&["install"]).expect(0);
    assert_eq!(hooks_path(&repo), "");
    let run = repo.git_in(&repo.root, &["commit", "--allow-empty", "-m", "x"]);
    assert_ne!(run.code, 0);
    assert!(run.text.contains("mine-ran"), "{}", run.text);
    assert!(!run.text.contains("not-reached"), "{}", run.text);
    let text = repo.snowhook(&["run", "pre-push", "-v"]).expect(0);
    assert!(text.contains("went-on"), "{text}");
}

#[cfg(unix)]
#[test]
fn a_husky_8_script_that_git_skips_is_left_out() {
    let repo = with_husky_8();
    repo.write(".husky/pre-commit", LOADS_HUSKY);
    repo.write_script(".husky/pre-push", LOADS_HUSKY);
    let text = repo.snowhook(&["migrate", "--write"]).expect(0);
    assert!(
        text.contains(".husky/pre-commit is not executable"),
        "{text}"
    );
    assert_eq!(config(&repo).hooks.len(), 1);
    assert_eq!(repo.read(".husky/pre-commit"), LOADS_HUSKY);
}

#[test]
fn a_script_that_stages_files_may_go_on_doing_so() {
    for (script, stages) in [
        ("npx lint-staged\n", true),
        ("npx prettier --write . && git add -u\n", true),
        ("# lint-staged is not used\nnpm test\n", false),
    ] {
        let repo = with_husky_9();
        repo.write(".husky/pre-commit", script);
        repo.write(".husky/pre-push", script);
        repo.snowhook(&["migrate", "--write"]).expect(0);
        let config = config(&repo);
        assert_eq!(
            config.hooks[&HookName::PreCommit].commands[0].stages_files,
            stages,
            "{script}"
        );
        assert!(!config.hooks[&HookName::PrePush].commands[0].stages_files);
    }
}

#[test]
fn install_changes_nothing_while_the_project_still_uses_husky() {
    for repo in [with_husky_8(), with_husky_9()] {
        let script = format!("{LOADS_HUSKY}echo mine\n");
        repo.write_script(".husky/pre-commit", &script);
        repo.write("snowhook.toml", &common::passing());
        let before = hooks_path(&repo);
        for args in [&["install"][..], &["install", "--force"]] {
            let text = repo.snowhook(args).expect(2);
            assert!(text.contains("Husky") && text.contains("migrate"), "{text}");
        }
        assert_eq!(hooks_path(&repo), before);
        assert_eq!(repo.read(".husky/pre-commit"), script);
        assert!(!repo.exists(".git/hooks/pre-commit"));
    }
}

#[test]
fn install_takes_git_back_in_the_clone_of_a_teammate() {
    for repo in [with_husky_8(), with_husky_9()] {
        repo.write("package.json", "{}");
        repo.write("snowhook.toml", &common::passing());
        let text = repo.snowhook(&["doctor"]).expect(1);
        assert!(
            text.contains("Husky") && text.contains("snowhook install"),
            "{text}"
        );
        let text = repo.snowhook(&["install"]).expect(0);
        assert!(text.contains("core.hooksPath"), "{text}");
        assert_eq!(hooks_path(&repo), "");
        assert!(repo.exists(".git/hooks/pre-commit"));
        repo.snowhook(&["doctor"]).expect(0);
        let text = repo.snowhook(&["install"]).expect(0);
        assert!(!text.contains("core.hooksPath"), "{text}");
    }
}

#[test]
fn a_hooks_folder_from_other_settings_is_not_taken_back() {
    let repo = with_husky_9();
    repo.write("package.json", "{}");
    repo.write("snowhook.toml", &common::passing());
    let shared = repo.home.path().join("shared");
    let global = repo.home.path().join("gitconfig");
    repo.git(&[
        "config",
        "--file",
        global.to_str().unwrap(),
        "core.hooksPath",
        shared.to_str().unwrap(),
    ]);
    let text = repo.snowhook(&["install"]).expect(2);
    assert!(text.contains("core.hooksPath"), "{text}");
    assert_eq!(hooks_path(&repo), ".husky/_");
    assert!(!shared.exists());
}

#[test]
fn a_package_in_a_subfolder_is_moved() {
    let repo = with_husky_9();
    std::fs::remove_file(repo.root.join("package.json")).unwrap();
    repo.write(
        "web/package.json",
        &PACKAGE.replace("\"husky\"\n", "\"cd .. && husky web/.husky\"\n"),
    );
    repo.write("web/pnpm-lock.yaml", "");
    repo.write("web/.husky/pre-commit", "cd web\necho mine-ran\n");
    repo.git(&["config", "core.hooksPath", "web/.husky/_"]);
    let text = repo.snowhook(&["migrate", "--write"]).expect(0);
    assert!(text.contains("pnpm add -D snowhook"), "{text}");
    // Snowhook finds the root by itself, and looks for its program where it was started.
    assert!(
        repo.read("web/package.json")
            .contains("\"prepare\": \"snowhook install\"")
    );
    repo.snowhook_in(&repo.root.join("web"), &["install"])
        .expect(0);
    assert_eq!(hooks_path(&repo), "");
    let text = repo.snowhook(&["run", "pre-commit", "-v"]).expect(0);
    assert!(text.contains("mine-ran"), "{text}");
}

#[test]
fn a_script_that_cannot_be_changed_is_named() {
    let repo = with_husky_9();
    repo.write(
        "package.json",
        &PACKAGE.replace("\"husky\"\n", "\"node .husky/install.mjs\"\n"),
    );
    repo.write(".husky/pre-commit", "npm test\n");
    let text = repo.snowhook(&["migrate", "--write"]).expect(0);
    assert!(
        text.contains("`prepare`") && text.contains("node .husky/install.mjs"),
        "{text}"
    );
}

#[test]
fn husky_4_is_not_supported_and_nothing_changes() {
    let repo = Repo::new();
    let package = r#"{ "devDependencies": { "husky": "^4.3.8" }, "husky": { "hooks": { "pre-commit": "npm test" } } }"#;
    repo.write("package.json", package);
    let text = repo.snowhook(&["migrate", "--write"]).expect(2);
    assert!(text.contains("Husky 4"), "{text}");
    assert_eq!(repo.read("package.json"), package);
    assert!(!repo.exists("snowhook.toml"));
}

#[test]
fn husky_and_cargo_husky_can_be_moved_together() {
    let repo = with_husky_9();
    repo.write(".husky/pre-commit", "npm test\n");
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"x\"\nedition = \"2021\"\n\n[dev-dependencies]\ncargo-husky = \"1\"\n",
    );
    repo.write("src/lib.rs", "");
    let text = repo.snowhook(&["doctor"]).expect(1);
    assert!(
        text.contains("cargo-husky") && text.contains("Husky"),
        "{text}"
    );
    repo.snowhook(&["migrate", "--write"]).expect(0);
    assert_eq!(
        config(&repo).hooks.keys().collect::<Vec<_>>(),
        [&HookName::PreCommit, &HookName::PrePush]
    );
    assert!(!repo.read("Cargo.toml").contains("husky"));
    assert!(!repo.read("package.json").contains("husky"));
}

#[test]
fn only_the_husky_lines_of_package_json_change() {
    let repo = with_husky_9();
    repo.write(".husky/pre-commit", "npm test\n");
    let text = "{\r\n\t\"version\": \"1.0.0\",\r\n\t\"b\": [1.50, \"é\"],\r\n\t\"a\": { \"z\": 1, \"y\": [] },\r\n\t\"devDependencies\": {\r\n\t\t\"husky\": \"9\"\r\n\t}\r\n}";
    repo.write("package.json", text);
    repo.snowhook(&["migrate", "--write"]).expect(0);
    assert_eq!(
        repo.read("package.json"),
        "{\r\n\t\"version\": \"1.0.0\",\r\n\t\"b\": [1.50, \"é\"],\r\n\t\"a\": { \"z\": 1, \"y\": [] }\r\n}"
    );
}
