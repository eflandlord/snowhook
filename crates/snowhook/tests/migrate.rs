mod common;

use common::{OWN_HOOK, Repo};
use snowhook_core::config::{Config, HookName, Script, Word};

/// A package with these dependencies.
fn with_cargo(dependencies: &str) -> Repo {
    let repo = Repo::new();
    package(&repo, "Cargo.toml", dependencies);
    repo
}

fn package(repo: &Repo, path: &str, dependencies: &str) {
    let text = format!("[package]\nname = \"x\"\nedition = \"2021\"\n{dependencies}");
    repo.write(path, &text);
    repo.write(&path.replace("Cargo.toml", "src/lib.rs"), "");
}

/// Every command as "hook: line".
fn commands(repo: &Repo) -> Vec<String> {
    let config = Config::parse(&repo.read("snowhook.toml"), "snowhook.toml").unwrap();
    let line = |script: &Script| match script {
        Script::Shell(line) => line.clone(),
        Script::Direct(words) => {
            let words: Vec<_> = words
                .iter()
                .map(|word| match word {
                    Word::Literal(text) => text.as_str(),
                    _ => "{}",
                })
                .collect();
            words.join(" ")
        }
    };
    config
        .hooks
        .iter()
        .flat_map(|(hook, settings)| {
            settings
                .commands
                .iter()
                .map(move |command| format!("{hook}: {}", line(&command.run)))
        })
        .collect()
}

#[test]
fn the_default_setup_is_previewed_then_written() {
    let repo = with_cargo("[dev-dependencies]\ncargo-husky = \"1\"\n");
    let cargo = repo.read("Cargo.toml");
    let text = repo.snowhook(&["migrate"]).expect(0);
    assert!(text.contains("cargo test --workspace"), "{text}");
    assert!(text.contains("Cargo.toml:5"), "{text}");
    assert_eq!(repo.read("Cargo.toml"), cargo);
    assert!(text.contains("--write"), "{text}");
    assert!(!repo.exists("snowhook.toml"));

    repo.snowhook(&["migrate", "--write"]).expect(0);
    assert_eq!(commands(&repo), ["pre-push: cargo test --workspace"]);
    assert_eq!(
        repo.read("Cargo.toml"),
        cargo.replace("[dev-dependencies]\ncargo-husky = \"1\"\n", "")
    );
}

#[test]
fn chosen_features_become_commands_in_the_same_order() {
    let repo = with_cargo(
        "[dev-dependencies.cargo-husky]\nversion = \"1\"\ndefault-features = false\nfeatures = [\"precommit-hook\", \"postmerge-hook\", \"run-cargo-fmt\", \"run-cargo-clippy\", \"run-cargo-check\"]\n",
    );
    repo.snowhook(&["migrate", "--write"]).expect(0);
    let lines = [
        "cargo check",
        "cargo clippy -- -D warnings",
        "cargo fmt -- --check",
    ];
    let expected: Vec<_> = ["pre-commit", "post-merge"]
        .iter()
        .flat_map(|hook| lines.iter().map(move |line| format!("{hook}: {line}")))
        .collect();
    assert_eq!(commands(&repo), expected);
}

#[test]
fn a_workspace_dependency_is_found() {
    let repo = Repo::new();
    repo.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"a\"]\n[workspace.dependencies]\ncargo-husky = { version = \"1\", default-features = false, features = [\"prepush-hook\"] }\n",
    );
    package(
        &repo,
        "a/Cargo.toml",
        "[dev-dependencies]\ncargo-husky = { workspace = true, features = [\"run-cargo-fmt\", \"run-for-all\"] }\n",
    );
    let text = repo.snowhook(&["migrate", "--write"]).expect(0);
    assert_eq!(commands(&repo), ["pre-push: cargo fmt --all -- --check"]);
    assert!(
        text.contains("Cargo.toml:4") && text.replace('\\', "/").contains("a/Cargo.toml:5"),
        "{text}"
    );
    for path in ["Cargo.toml", "a/Cargo.toml"] {
        assert!(!repo.read(path).contains("husky"), "{path}");
    }
}

#[test]
fn user_hooks_are_kept_and_called() {
    let repo = with_cargo(
        "[dev-dependencies]\ncargo-husky = { version = \"1\", default-features = false, features = [\"user-hooks\"] }\n",
    );
    repo.write_script(
        ".cargo-husky/hooks/pre-commit",
        "#!/bin/sh\necho mine-ran\nexit 1\n",
    );
    repo.write_script(
        ".cargo-husky/hooks/commit-msg",
        "#!/bin/sh\ncat \"$1\"\nexit 1\n",
    );
    repo.write(".cargo-husky/hooks/README", "text");
    repo.snowhook(&["migrate", "--write"]).expect(0);
    repo.snowhook(&["install"]).expect(0);
    let run = repo.git_in(&repo.root, &["commit", "--allow-empty", "-m", "x"]);
    assert_ne!(run.code, 0);
    assert!(run.text.contains("mine-ran"), "{}", run.text);
    repo.write("message", "the message");
    let text = repo
        .snowhook(&["run", "commit-msg", "--", "message"])
        .expect(1);
    assert!(text.contains("the message"), "{text}");
}

#[test]
fn it_refuses_without_cargo_husky_or_with_a_config() {
    let repo = with_cargo("");
    let text = repo.snowhook(&["migrate"]).expect(2);
    assert!(text.contains("cargo-husky"), "{text}");
    let repo = with_cargo("[dev-dependencies]\ncargo-husky = \"1\"\n");
    repo.write("snowhook.toml", "# mine\n");
    repo.snowhook(&["migrate", "--write"]).expect(2);
    assert_eq!(repo.read("snowhook.toml"), "# mine\n");
}

#[test]
fn it_never_touches_installed_hooks() {
    let repo = with_cargo("[dev-dependencies]\ncargo-husky = \"1\"\n");
    repo.write_script(".git/hooks/pre-push", OWN_HOOK);
    repo.snowhook(&["migrate", "--write"]).expect(0);
    assert_eq!(repo.read(".git/hooks/pre-push"), OWN_HOOK);
    assert_eq!(
        Config::parse(&repo.read("snowhook.toml"), "x")
            .unwrap()
            .hooks
            .keys()
            .collect::<Vec<_>>(),
        [&HookName::PrePush]
    );
}

#[test]
fn only_the_projects_own_packages_count() {
    let repo = with_cargo(
        "[dev-dependencies]\ncargo-husky = { version = \"1\", default-features = false, features = [\"precommit-hook\", \"run-cargo-fmt\"] }\n",
    );
    package(
        &repo,
        "vendor/foo/Cargo.toml",
        "[dev-dependencies]\ncargo-husky = \"1\"\n",
    );
    repo.snowhook(&["migrate", "--write"]).expect(0);
    assert_eq!(commands(&repo), ["pre-commit: cargo fmt -- --check"]);
}

#[test]
fn a_renamed_dependency_is_found() {
    let repo =
        with_cargo("[dev-dependencies]\nhusky = { package = \"cargo-husky\", version = \"1\" }\n");
    let text = repo.snowhook(&["migrate"]).expect(0);
    assert!(text.contains("cargo test"), "{text}");
    let text = repo.snowhook(&["migrate", "--write"]).expect(0);
    assert!(text.contains("Cargo.toml:5"), "{text}");
    assert!(!repo.read("Cargo.toml").contains("husky"));
}

#[test]
fn everything_else_in_the_manifest_stays_as_it_is() {
    let head = "[package]\nname = \"x\"\nedition = \"2021\"\n";
    for (before, after) in [
        (
            "\n[dependencies] # used at run time\n\n# For the tests.\n[dev-dependencies]\n# Keep sorted\ncargo-husky = { version = \"1\", features = [ \"user-hooks\" ] } # old\nlog   =   '0.4' # keep\n",
            "\n[dependencies] # used at run time\n\n# For the tests.\n[dev-dependencies]\n# Keep sorted\nlog   =   '0.4' # keep\n",
        ),
        (
            "\n[dev-dependencies]\ncargo-husky.version = \"1\"\ncargo-husky.features = [\n  \"user-hooks\",\n]\n\n[lib]\nname = \"y\"",
            "\n[lib]\nname = \"y\"",
        ),
        (
            "\n[dev-dependencies.cargo-husky]\nversion = \"1\"\n# why\nfeatures = [\"user-hooks\"]\n\n[dev-dependencies.log]\nversion = \"0.4\"\n",
            "\n# why\n\n[dev-dependencies.log]\nversion = \"0.4\"\n",
        ),
        // One line ends differently from the others.
        (
            "\r\n[dev-dependencies]\nlog = \"0.4\"\ncargo-husky = \"1\"\n",
            "\r\n[dev-dependencies]\nlog = \"0.4\"\n",
        ),
    ] {
        for (start, line_end) in [("", "\n"), ("\u{feff}", "\n"), ("", "\r\n")] {
            let repo = with_cargo("");
            repo.write_script(".cargo-husky/hooks/pre-commit", "#!/bin/sh\n");
            let text = |tail: &str| {
                let text = format!("{start}{head}{tail}");
                if line_end == "\n" {
                    text
                } else {
                    text.replace("\r\n", "\n").replace('\n', line_end)
                }
            };
            repo.write("Cargo.toml", &text(before));
            repo.snowhook(&["migrate", "--write"]).expect(0);
            assert_eq!(repo.read("Cargo.toml"), text(after));
        }
    }
}

#[test]
fn a_list_on_one_line_is_only_named() {
    let repo = with_cargo("");
    let cargo = format!(
        "dev-dependencies = {{ cargo-husky = \"1\", log = \"0.4\" }}\n{}",
        repo.read("Cargo.toml")
    );
    repo.write("Cargo.toml", &cargo);
    let text = repo.snowhook(&["migrate", "--write"]).expect(0);
    assert!(text.contains("by hand"), "{text}");
    assert_eq!(repo.read("Cargo.toml"), cargo);
}

#[test]
fn a_dependency_for_one_system_is_removed() {
    let repo = with_cargo("[target.'cfg(unix)'.dev-dependencies.cargo-husky]\nversion = \"1\"\n");
    repo.snowhook(&["migrate", "--write"]).expect(0);
    assert!(!repo.read("Cargo.toml").contains("husky"));
}

#[test]
fn a_dependency_that_a_feature_needs_is_only_named() {
    let repo = with_cargo(
        "[dependencies]\ncargo-husky = { version = \"1\", optional = true }\n[features]\nhooks = [\"dep:cargo-husky\"]\n",
    );
    let cargo = repo.read("Cargo.toml");
    let text = repo.snowhook(&["migrate", "--write"]).expect(0);
    assert!(
        text.contains("by hand") && text.contains("Cargo.toml:5"),
        "{text}"
    );
    assert_eq!(repo.read("Cargo.toml"), cargo);
}

#[cfg(unix)]
#[test]
fn a_script_that_cannot_run_is_left_out() {
    let repo = with_cargo(
        "[dev-dependencies]\ncargo-husky = { version = \"1\", default-features = false, features = [\"user-hooks\"] }\n",
    );
    repo.write(".cargo-husky/hooks/pre-commit", "#!/bin/sh\n");
    repo.write_script(".cargo-husky/hooks/pre-push", "#!/bin/sh\n");
    let text = repo.snowhook(&["migrate", "--write"]).expect(0);
    assert!(text.contains("pre-commit is not executable"), "{text}");
    assert_eq!(commands(&repo).len(), 1);
}

#[test]
fn a_renamed_dependency_of_a_workspace_is_removed_everywhere() {
    let repo = Repo::new();
    repo.write(
        "Cargo.toml",
        "[workspace]\nmembers = [\"a\"]\n[workspace.dependencies]\nhooks = { package = \"cargo-husky\", version = \"1\" }\n",
    );
    package(
        &repo,
        "a/Cargo.toml",
        "[dev-dependencies]\nhooks.workspace = true\n",
    );
    repo.snowhook(&["migrate", "--write"]).expect(0);
    assert!(!repo.read("Cargo.toml").contains("husky"));
    assert!(!repo.read("a/Cargo.toml").contains("hooks"));
}

#[test]
fn a_line_that_stays_is_not_listed_as_removed() {
    let repo = with_cargo("[dev-dependencies]\ncargo-husky = \"1\"\n");
    let patch =
        "\n[patch.crates-io]\ncargo-husky = { git = \"https://example.com/cargo-husky\" }\n";
    let manifest = repo.read("Cargo.toml") + patch;
    repo.write("Cargo.toml", &manifest);
    let line = manifest.lines().count();
    let found = snowhook_core::git::Repo::discover_by_folder(&repo.root);
    let migration = snowhook_core::migrate::Migration::plan(&found.unwrap().unwrap()).unwrap();
    let changes: Vec<_> = migration
        .edits
        .iter()
        .flat_map(|edit| &edit.changes)
        .collect();
    let place = format!("Cargo.toml:{line}");
    assert!(
        changes.iter().all(|change| !change.contains(&place)),
        "{changes:?}"
    );
    assert!(
        migration.notes.iter().any(|note| note.contains(&place)),
        "{:?}",
        migration.notes
    );
}
