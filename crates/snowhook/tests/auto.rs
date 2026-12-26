//! `snowhook-auto` installs hooks while Cargo builds a project.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::{OWN_HOOK, Repo, passing};
use snowhook_core::auto::{Place, install};

const MANIFEST: &str = "[dev-dependencies]\nsnowhook-auto = \"0.1\"\n";

fn project() -> Repo {
    let repo = Repo::with_config(&passing());
    repo.write("Cargo.toml", MANIFEST);
    repo.write("target/debug/out/x", "");
    repo
}

fn place(out_dir: PathBuf) -> Place {
    Place {
        root: None,
        out_dir: Some(out_dir),
        current: None,
    }
}

#[test]
fn hooks_are_installed_for_the_repository_around_the_target_folder() {
    let repo = project();
    let done = install(&place(repo.root.join("target/debug/out")));
    assert!(done.warnings.is_empty(), "{:?}", done.warnings);
    assert_eq!(done.config.unwrap().file_name().unwrap(), "snowhook.toml");
    assert!(repo.exists(".git/hooks/pre-commit"));
}

#[test]
fn a_target_folder_elsewhere_falls_back_to_the_current_folder() {
    let repo = project();
    let outside = repo.home.path().join("target");
    fs::create_dir(&outside).unwrap();
    let done = install(&place(outside.clone()));
    assert!(
        done.warnings[0].contains("SNOWHOOK_ROOT"),
        "{:?}",
        done.warnings
    );
    assert!(!repo.exists(".git/hooks/pre-commit"));

    install(&Place {
        current: Some(repo.root.join("target")),
        ..place(outside.clone())
    });
    assert!(repo.exists(".git/hooks/pre-commit"));

    fs::remove_file(repo.root.join(".git/hooks/pre-commit")).unwrap();
    install(&Place {
        root: Some(repo.root.clone()),
        ..place(outside)
    });
    assert!(repo.exists(".git/hooks/pre-commit"));
}

#[test]
fn a_repository_that_does_not_use_it_is_left_alone() {
    let other = Repo::with_config(&passing());
    other.write("Cargo.toml", "[package]\nname = \"other\"\n");
    let repo = project();
    install(&Place {
        current: Some(repo.root.clone()),
        ..place(other.root.clone())
    });
    assert!(!other.exists(".git/hooks/pre-commit"));
    assert!(repo.exists(".git/hooks/pre-commit"));
}

#[test]
fn problems_are_warnings_and_existing_hooks_stay() {
    let repo = project();
    repo.write_script(".git/hooks/pre-commit", OWN_HOOK);
    let done = install(&place(repo.root.clone()));
    assert!(
        done.warnings[0].contains("pre-commit"),
        "{:?}",
        done.warnings
    );
    assert_eq!(repo.read(".git/hooks/pre-commit"), OWN_HOOK);

    repo.write("snowhook.toml", "[mesages]\n");
    let done = install(&place(repo.root.clone()));
    assert!(done.warnings[0].contains("mesages"), "{:?}", done.warnings);

    fs::remove_file(repo.root.join("snowhook.toml")).unwrap();
    let done = install(&place(repo.root.clone()));
    assert!(
        done.warnings[0].contains("snowhook init"),
        "{:?}",
        done.warnings
    );
    assert!(
        done.config.is_some(),
        "it must notice when the file is added"
    );

    let nowhere = Place {
        root: None,
        out_dir: None,
        current: None,
    };
    assert_eq!(install(&nowhere).warnings.len(), 1);
}

#[test]
fn hooks_that_other_worktrees_need_stay() {
    let repo = project();
    repo.commit_all("feat: x");
    install(&place(repo.root.clone()));
    let linked = repo.home.path().join("linked");
    repo.git(&["worktree", "add", "-q", linked.to_str().unwrap()]);
    fs::write(linked.join("snowhook.toml"), "[messages]\n").unwrap();
    install(&place(linked));
    assert!(repo.exists(".git/hooks/commit-msg"));
    assert!(repo.exists(".git/hooks/pre-commit"));
}

#[test]
fn a_copy_of_the_crate_does_not_count_as_a_project() {
    // Someone keeps their home folder in Git, with Cargo's downloads and the target folder in it.
    let home = Repo::with_config(&passing());
    home.write(
        "registry/snowhook-auto/Cargo.toml",
        "[package]\nname = \"snowhook-auto\"\n",
    );
    let repo = project();
    install(&Place {
        current: Some(repo.root.clone()),
        ..place(home.root.clone())
    });
    assert!(!home.exists(".git/hooks/pre-commit"));
    assert!(repo.exists(".git/hooks/pre-commit"));
}

/// Real builds. The first has its target folder outside the repository, the second inside.
#[test]
fn cargo_builds_install_the_hooks() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = Repo::with_config(&passing());
    let auto = workspace
        .join("crates/snowhook-auto")
        .to_str()
        .unwrap()
        .replace('\\', "/");
    repo.write(
        "Cargo.toml",
        &format!(
            "[package]\nname = \"demo\"\nedition = \"2024\"\n[dev-dependencies]\nsnowhook-auto = {{ path = '{auto}' }}\n"
        ),
    );
    repo.write("src/lib.rs", "");
    fs::copy(workspace.join("Cargo.lock"), repo.root.join("Cargo.lock")).unwrap();
    // Git sets GIT_DIR for the hooks of a linked worktree, and it would win over the folder.
    let other = Repo::new();
    let build = |target: &Path, current: &Path, ci: &str| {
        let mut command = repo.command(env!("CARGO"), &repo.root);
        for (name, folder) in [("CARGO_HOME", ".cargo"), ("RUSTUP_HOME", ".rustup")] {
            let home = std::env::home_dir().unwrap();
            command.env(
                name,
                std::env::var_os(name).unwrap_or(home.join(folder).into()),
            );
        }
        let output = command
            .args(["test", "--no-run", "--offline", "--target-dir"])
            .arg(target)
            .env("PWD", current)
            .env("CI", ci)
            .env("GIT_DIR", other.root.join(".git"))
            .output()
            .unwrap();
        common::Run::from(output).expect(0);
    };
    let outside = repo.home.path().join("target");
    let hook = repo.root.join(".git/hooks/pre-commit");
    build(&outside, &repo.root, "true");
    assert!(!hook.exists());
    build(&outside, &repo.root, "");
    assert!(hook.exists());

    // Without a change, the build script does not run again. With one, it does.
    fs::remove_file(&hook).unwrap();
    let inside = repo.root.join("target");
    fs::rename(&outside, &inside).unwrap();
    repo.write("snowhook.toml", &(passing() + "\n[messages]\n"));
    build(&inside, repo.home.path(), "");
    assert!(hook.exists());
    assert!(repo.exists(".git/hooks/commit-msg"));
    assert!(!other.exists(".git/hooks/pre-commit"));
}

#[test]
fn a_check_that_another_worktree_needs_stays_in_a_shared_hook() {
    let repo = project();
    let command = common::shell("commit-msg", "x", "true", "");
    repo.write("snowhook.toml", &(String::from("[messages]\n") + &command));
    repo.commit_all("feat: x");
    install(&place(repo.root.clone()));
    let before = repo.read(".git/hooks/commit-msg");
    let linked = repo.home.path().join("linked");
    repo.git(&["worktree", "add", "-q", linked.to_str().unwrap()]);
    fs::write(linked.join("snowhook.toml"), command).unwrap();
    install(&place(linked));
    assert_eq!(repo.read(".git/hooks/commit-msg"), before);
}
