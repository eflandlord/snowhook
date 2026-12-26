mod common;

use common::{OWN_HOOK, Repo, Run, passing};

fn healthy() -> Repo {
    let repo = Repo::with_config(&passing());
    repo.snowhook(&["install"]).expect(0);
    repo
}

#[test]
fn a_healthy_repository_passes() {
    let text = healthy().snowhook(&["doctor"]).expect(0);
    assert!(text.contains("No problems"), "{text}");
}

#[test]
fn a_missing_or_wrong_config_is_a_problem() {
    let text = Repo::new().snowhook(&["doctor"]).expect(1);
    assert!(text.contains("snowhook init"), "{text}");
    let text = Repo::with_config("[mesages]\n")
        .snowhook(&["doctor"])
        .expect(1);
    assert!(
        text.contains("snowhook.toml:1") && text.contains("messages"),
        "{text}"
    );
}

#[test]
fn hooks_that_do_not_run_are_problems() {
    let repo = Repo::with_config(&passing());
    let text = repo.snowhook(&["doctor"]).expect(1);
    assert!(
        text.contains("pre-commit") && text.contains("snowhook install"),
        "{text}"
    );

    repo.write_script(".git/hooks/pre-commit", OWN_HOOK);
    let text = repo.snowhook(&["doctor"]).expect(1);
    assert!(text.contains("snowhook install --force"), "{text}");

    let repo = healthy();
    let edited = repo.read(".git/hooks/pre-commit") + "# more\n";
    repo.write_script(".git/hooks/pre-commit", &edited);
    let text = repo.snowhook(&["doctor"]).expect(1);
    assert!(text.contains("edited"), "{text}");
}

#[test]
fn a_hook_that_this_config_does_not_have_is_named() {
    let repo = healthy();
    repo.write("snowhook.toml", "");
    let text = repo.snowhook(&["doctor"]).expect(0);
    assert!(
        text.contains("pre-commit is installed") && text.contains("snowhook uninstall"),
        "{text}"
    );
}

#[cfg(unix)]
#[test]
fn a_hook_that_is_not_executable_is_a_problem() {
    use std::os::unix::fs::PermissionsExt;
    let repo = healthy();
    let hook = repo.root.join(".git/hooks/pre-commit");
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o644)).unwrap();
    let text = repo.snowhook(&["doctor"]).expect(1);
    assert!(text.contains("executable"), "{text}");
}

#[test]
fn a_command_whose_program_is_missing_is_a_problem() {
    let repo = Repo::with_config(
        "[[hooks.pre-commit.commands]]\nname = \"lint\"\nrun = \"no-such-program-here --x\"\n",
    );
    repo.snowhook(&["install"]).expect(0);
    let text = repo.snowhook(&["doctor"]).expect(1);
    assert!(
        text.contains("lint") && text.contains("no-such-program-here"),
        "{text}"
    );
}

#[test]
fn a_shared_hooks_folder_is_a_problem() {
    let repo = healthy();
    let shared = repo.home.path().join("shared");
    std::fs::create_dir(&shared).unwrap();
    repo.git(&["config", "core.hooksPath", shared.to_str().unwrap()]);
    let text = repo.snowhook(&["doctor"]).expect(1);
    assert!(text.contains("core.hooksPath"), "{text}");
}

#[test]
fn a_program_the_hooks_cannot_find_is_a_problem() {
    let repo = healthy();
    let output = repo
        .command(common::BIN, &repo.root)
        .arg("doctor")
        .env("SNOWHOOK_BIN", "no-such-snowhook")
        .output()
        .unwrap();
    let text = Run::from(output).expect(1);
    assert!(text.contains("no-such-snowhook"), "{text}");
}

#[test]
fn skipped_hooks_and_cargo_husky_are_only_mentioned() {
    let repo = healthy();
    repo.write("src/lib.rs", "");
    repo.write(
        "Cargo.toml",
        "[package]\nname = \"x\"\nedition = \"2021\"\n[dev-dependencies]\ncargo-husky = \"1\"\n",
    );
    let output = repo
        .command(common::BIN, &repo.root)
        .arg("doctor")
        .env("SNOWHOOK", "0")
        .output()
        .unwrap();
    let text = Run::from(output).expect(0);
    assert!(text.contains("SNOWHOOK=0"), "{text}");
    assert!(text.contains("snowhook migrate"), "{text}");
}

#[test]
fn a_program_in_a_subfolder_is_fine_in_every_worktree() {
    let repo = Repo::with_config(&passing());
    repo.write(".gitignore", "node_modules\n");
    repo.write("frontend/a", "");
    repo.write("other/node_modules/.bin/snowhook", "");
    repo.commit_all("feat: x");
    repo.write("frontend/node_modules/.bin/snowhook", "");
    repo.snowhook_in(&repo.root.join("frontend"), &["install"])
        .expect(0);
    let script = repo.read(".git/hooks/pre-commit");
    assert!(script.contains("frontend"));

    repo.snowhook_in(&repo.root.join("other"), &["doctor"])
        .expect(0);
    let linked = repo.home.path().join("linked");
    repo.git(&["worktree", "add", "-q", linked.to_str().unwrap()]);
    repo.snowhook_in(&linked, &["doctor"]).expect(0);
    repo.snowhook_in(&linked, &["install"]).expect(0);
    assert_eq!(repo.read(".git/hooks/pre-commit"), script);
}

#[test]
fn it_needs_a_repository() {
    let repo = Repo::new();
    repo.snowhook_in(repo.home.path(), &["doctor"]).expect(2);
}

/// Runs `doctor` with a `gh` that answers with this JSON.
#[cfg(unix)]
fn with_gh(answer: &str, code: i32) -> String {
    let repo = Repo::with_config(&(common::shell("pre-commit", "x", "true", "") + "[messages]\n"));
    repo.git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/eflandlord/snowhook",
    ]);
    repo.snowhook(&["install"]).expect(0);
    let bin = repo.home.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    repo.write_script(
        "../bin/gh",
        &format!("#!/bin/sh\necho '{answer}'\nexit {code}\n"),
    );
    // macOS scans a new script when it first runs, which can take longer than doctor waits.
    let _ = repo.command("sh", &bin).args(["-c", "./gh"]).output();
    let path = std::env::var("PATH").unwrap();
    let output = repo
        .command(common::BIN, &repo.root)
        .arg("doctor")
        .env("PATH", format!("{}:{path}", bin.display()))
        .output()
        .unwrap();
    Run::from(output).expect(0)
}

#[cfg(unix)]
#[test]
fn squash_settings_are_recommended_and_never_changed() {
    let settings = |title: &str, body: &str| {
        format!(
            r#"{{"allow_squash_merge":true,"squash_merge_commit_title":"{title}","squash_merge_commit_message":"{body}"}}"#
        )
    };
    let text = with_gh(&settings("COMMIT_OR_PR_TITLE", "COMMIT_MESSAGES"), 0);
    assert!(
        text.contains("Pull request title and description"),
        "{text}"
    );
    for body in ["PR_BODY", "BLANK"] {
        let text = with_gh(&settings("PR_TITLE", body), 0);
        assert!(
            !text.contains("Pull request title and description"),
            "{text}"
        );
        assert!(text.contains("No problems"), "{text}");
    }
    let text = with_gh("", 4);
    assert!(text.contains("not checked"), "{text}");
    let text = with_gh(r#"{"allow_squash_merge":null}"#, 0);
    assert!(text.contains("not checked"), "{text}");
}

#[cfg(unix)]
#[test]
fn a_program_from_the_project_starts_only_once_hooks_are_installed() {
    let repo = Repo::with_config(&passing());
    repo.write_script(
        "node_modules/.bin/snowhook",
        "#!/bin/sh\ntouch started\necho snowhook 9.9.9\n",
    );
    let doctor = |code| {
        let mut command = repo.command(common::BIN, &repo.root);
        let output = command.arg("doctor").env_remove("SNOWHOOK_BIN").output();
        Run::from(output.unwrap()).expect(code)
    };
    doctor(1);
    assert!(!repo.exists("started"));
    repo.snowhook(&["install"]).expect(0);
    assert!(doctor(0).contains("9.9.9"));
    assert!(repo.exists("started"));
}

#[cfg(unix)]
#[test]
fn doctor_and_the_hooks_find_the_same_program() {
    let repo = healthy();
    let fake = |path: &str, version: &str| {
        repo.write_script(path, &format!("#!/bin/sh\necho snowhook {version}\n"));
    };
    let bin = repo.home.path().join("bin");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let expect = |version: &str| {
        for (program, args) in [
            (common::BIN, vec!["doctor"]),
            ("sh", vec![".git/hooks/pre-commit"]),
        ] {
            let mut command = repo.command(program, &repo.root);
            command.env_remove("SNOWHOOK_BIN").env("PATH", &path);
            let run = Run::from(command.args(args).output().unwrap());
            assert!(
                run.text.contains(version),
                "{program}, {version}: {}",
                run.text
            );
        }
    };
    fake("../bin/snowhook", "1.0.1");
    // Not executable, so the hook does not use it.
    repo.write("node_modules/.bin/snowhook", "#!/bin/sh\n");
    expect("1.0.1");
    fake(".venv/bin/snowhook", "1.0.2");
    expect("1.0.2");
    fake("node_modules/.bin/snowhook", "1.0.3");
    expect("1.0.3");
}

#[cfg(unix)]
#[test]
fn a_program_that_only_this_environment_has_is_mentioned() {
    let repo = healthy();
    let venv = repo.home.path().join("venvs/x");
    repo.write_script(
        "../venvs/x/bin/snowhook",
        "#!/bin/sh\necho snowhook 0.1.0\n",
    );
    let path = format!("{}/bin:{}", venv.display(), std::env::var("PATH").unwrap());
    let output = repo
        .command(common::BIN, &repo.root)
        .arg("doctor")
        .env_remove("SNOWHOOK_BIN")
        .env("VIRTUAL_ENV", &venv)
        .env("PATH", path)
        .output()
        .unwrap();
    let text = Run::from(output).expect(0);
    assert!(text.contains("SNOWHOOK_BIN"), "{text}");
}

#[test]
fn the_advice_fits_the_problem() {
    let repo = Repo::with_config(&common::shell("pre-commit", "x", "true", "cwd = \"nope\""));
    repo.snowhook(&["install"]).expect(0);
    let text = repo.snowhook(&["doctor"]).expect(1);
    assert!(text.contains("change `cwd`"), "{text}");
    let output = repo
        .command(common::BIN, &repo.root)
        .arg("doctor")
        .env("SNOWHOOK_BIN", "no-such-snowhook")
        .output()
        .unwrap();
    let text = Run::from(output).expect(1);
    assert!(text.contains("Correct SNOWHOOK_BIN"), "{text}");
    assert!(!text.contains("npm install -D"), "{text}");

    let repo = Repo::with_config("[messages]\n");
    repo.git(&["remote", "add", "origin", "https://gitlab.com/a/b"]);
    repo.snowhook(&["install"]).expect(0);
    let text = repo.snowhook(&["doctor"]).expect(0);
    assert!(!text.contains("`gh`"), "{text}");
}

#[test]
fn a_missing_git_is_not_a_missing_repository() {
    let repo = healthy();
    let empty = repo.home.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    let output = repo
        .command(common::BIN, &repo.root)
        .arg("doctor")
        .env("PATH", empty)
        .output()
        .unwrap();
    let text = Run::from(output).expect(2);
    assert!(text.contains("Git is not installed"), "{text}");
}
