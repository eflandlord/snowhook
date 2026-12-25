mod common;

use std::fs;

use common::{Repo, make_executable, shell};

const MARKER: &str = "Managed by Snowhook";
const OWN_HOOK: &str = "#!/bin/sh\n# my own hook\necho mine\n";

fn failing() -> String {
    shell(
        "pre-commit",
        "always-fails",
        "echo blocked-by-snowhook; exit 1",
        "",
    )
}

fn passing() -> String {
    shell("pre-commit", "always-passes", "true", "")
}

#[test]
fn an_installed_hook_blocks_a_bad_commit() {
    let repo = Repo::with_config(&failing());
    repo.snowhook(&["install"]).expect(0);
    repo.write("a.txt", "a");
    repo.git(&["add", "a.txt"]);
    let run = repo.git_in(&repo.root, &["commit", "-m", "x"]);
    assert_ne!(run.code, 0);
    assert!(run.text.contains("blocked-by-snowhook"), "{}", run.text);
}

#[test]
fn an_installed_hook_lets_a_good_commit_through() {
    let repo = Repo::with_config(&passing());
    repo.snowhook(&["install"]).expect(0);
    repo.write("a.txt", "a");
    repo.git(&["add", "a.txt"]);
    repo.git(&["commit", "-q", "-m", "x"]);
    assert_eq!(repo.git(&["log", "--format=%s"]), "x");
}

#[test]
fn installs_only_the_configured_hooks() {
    let repo = Repo::with_config(&passing());
    repo.snowhook(&["install"]).expect(0);
    assert!(repo.read(".git/hooks/pre-commit").contains(MARKER));
    assert!(!repo.exists(".git/hooks/pre-push"));
}

#[test]
fn installing_twice_changes_nothing() {
    let repo = Repo::with_config(&passing());
    repo.snowhook(&["install"]).expect(0);
    let first = repo.read(".git/hooks/pre-commit");
    let text = repo.snowhook(&["install"]).expect(0);
    assert_eq!(repo.read(".git/hooks/pre-commit"), first);
    assert!(text.contains("up to date"), "{text}");
    assert!(!repo.exists(".git/hooks/pre-commit.snowhook-backup"));
}

#[test]
fn creates_a_missing_hooks_folder() {
    let repo = Repo::with_config(&passing());
    let _ = fs::remove_dir_all(repo.root.join(".git/hooks"));
    repo.snowhook(&["install"]).expect(0);
    assert!(repo.exists(".git/hooks/pre-commit"));
}

#[test]
fn a_hook_removed_from_the_config_is_removed_on_the_next_install() {
    let repo = Repo::with_config(&(passing() + &shell("pre-push", "p", "true", "")));
    repo.snowhook(&["install"]).expect(0);
    assert!(repo.exists(".git/hooks/pre-push"));
    repo.write("snowhook.toml", &passing());
    repo.snowhook(&["install"]).expect(0);
    assert!(!repo.exists(".git/hooks/pre-push"));
    assert!(repo.exists(".git/hooks/pre-commit"));
}

#[test]
fn an_existing_hook_is_not_replaced_without_force() {
    let repo = Repo::with_config(&(passing() + &shell("pre-push", "p", "true", "")));
    repo.write_script(".git/hooks/pre-commit", OWN_HOOK);
    let text = repo.snowhook(&["install"]).expect(2);
    assert!(text.contains("pre-commit"), "{text}");
    assert!(text.contains("--force"), "{text}");
    assert_eq!(repo.read(".git/hooks/pre-commit"), OWN_HOOK);
    assert!(
        !repo.exists(".git/hooks/pre-push"),
        "nothing may be half installed"
    );
}

#[test]
fn force_backs_up_an_existing_hook_and_uninstall_restores_it() {
    let repo = Repo::with_config(&passing());
    repo.write_script(".git/hooks/pre-commit", OWN_HOOK);
    let text = repo.snowhook(&["install", "--force"]).expect(0);
    assert!(text.contains("pre-commit.snowhook-backup"), "{text}");
    assert!(repo.read(".git/hooks/pre-commit").contains(MARKER));
    assert_eq!(repo.read(".git/hooks/pre-commit.snowhook-backup"), OWN_HOOK);

    repo.snowhook(&["uninstall"]).expect(0);
    assert_eq!(repo.read(".git/hooks/pre-commit"), OWN_HOOK);
    assert!(!repo.exists(".git/hooks/pre-commit.snowhook-backup"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(repo.root.join(".git/hooks/pre-commit"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(
            mode & 0o111,
            0o111,
            "the restored hook must stay executable"
        );
    }
}

#[test]
fn a_second_backup_never_overwrites_the_first() {
    let repo = Repo::with_config(&passing());
    repo.write_script(".git/hooks/pre-commit", OWN_HOOK);
    repo.snowhook(&["install", "--force"]).expect(0);
    let other = "#!/bin/sh\n# another tool\n";
    repo.write_script(".git/hooks/pre-commit", other);
    repo.snowhook(&["install", "--force"]).expect(0);
    assert_eq!(repo.read(".git/hooks/pre-commit.snowhook-backup"), OWN_HOOK);
    assert_eq!(repo.read(".git/hooks/pre-commit.snowhook-backup.2"), other);

    repo.snowhook(&["uninstall"]).expect(0);
    assert_eq!(
        repo.read(".git/hooks/pre-commit"),
        other,
        "the newest backup is restored"
    );
    assert_eq!(repo.read(".git/hooks/pre-commit.snowhook-backup"), OWN_HOOK);
}

#[cfg(unix)]
#[test]
fn a_hook_that_is_a_symlink_never_has_its_target_overwritten() {
    let repo = Repo::with_config(&passing());
    repo.write_script("scripts/check.sh", OWN_HOOK);
    fs::create_dir_all(repo.root.join(".git/hooks")).unwrap();
    std::os::unix::fs::symlink(
        "../../scripts/check.sh",
        repo.root.join(".git/hooks/pre-commit"),
    )
    .unwrap();
    repo.snowhook(&["install", "--force"]).expect(0);
    assert_eq!(repo.read("scripts/check.sh"), OWN_HOOK);
    repo.snowhook(&["uninstall"]).expect(0);
    assert_eq!(repo.read(".git/hooks/pre-commit"), OWN_HOOK);
    assert!(
        fs::symlink_metadata(repo.root.join(".git/hooks/pre-commit"))
            .unwrap()
            .is_symlink()
    );
}

#[test]
fn uninstall_removes_only_snowhook_hooks() {
    let repo = Repo::with_config(&passing());
    repo.snowhook(&["install"]).expect(0);
    repo.write_script(".git/hooks/post-merge", OWN_HOOK);
    repo.snowhook(&["uninstall"]).expect(0);
    assert!(!repo.exists(".git/hooks/pre-commit"));
    assert_eq!(repo.read(".git/hooks/post-merge"), OWN_HOOK);
    repo.snowhook(&["uninstall"]).expect(0);
}

#[test]
fn uninstall_works_without_a_config() {
    let repo = Repo::with_config(&passing());
    repo.snowhook(&["install"]).expect(0);
    fs::remove_file(repo.root.join("snowhook.toml")).unwrap();
    repo.snowhook(&["uninstall"]).expect(0);
    assert!(!repo.exists(".git/hooks/pre-commit"));
}

#[test]
fn works_with_a_custom_hooks_path_inside_the_repository() {
    let repo = Repo::with_config(&failing());
    repo.git(&["config", "core.hooksPath", "tools/git hooks"]);
    repo.snowhook(&["install"]).expect(0);
    assert!(repo.read("tools/git hooks/pre-commit").contains(MARKER));
    assert!(!repo.exists(".git/hooks/pre-commit"));
    assert_ne!(
        repo.git_in(&repo.root, &["commit", "--allow-empty", "-m", "x"])
            .code,
        0
    );
}

#[test]
fn refuses_a_hooks_path_shared_outside_the_repository() {
    let repo = Repo::with_config(&passing());
    let shared = repo.home.path().join("shared-hooks");
    fs::create_dir(&shared).unwrap();
    repo.git(&["config", "core.hooksPath", shared.to_str().unwrap()]);
    let text = repo.snowhook(&["install", "--force"]).expect(2);
    assert!(text.contains("outside this repository"), "{text}");
    assert!(text.contains("core.hooksPath"), "{text}");
    assert_eq!(fs::read_dir(&shared).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn refuses_a_hooks_folder_that_is_a_symlink_to_the_outside() {
    let repo = Repo::with_config(&passing());
    let shared = repo.home.path().join("shared-hooks");
    fs::create_dir(&shared).unwrap();
    let _ = fs::remove_dir_all(repo.root.join(".git/hooks"));
    std::os::unix::fs::symlink(&shared, repo.root.join(".git/hooks")).unwrap();
    repo.snowhook(&["install"]).expect(2);
    assert_eq!(fs::read_dir(&shared).unwrap().count(), 0);
}

#[test]
fn a_worktree_uses_the_shared_hooks_of_its_repository() {
    let repo = Repo::with_config(&failing());
    repo.commit_all("first");
    let worktree = repo.home.path().join("linked tree");
    repo.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "linked",
        worktree.to_str().unwrap(),
    ]);
    repo.snowhook_in(&worktree, &["install"]).expect(0);
    assert!(repo.read(".git/hooks/pre-commit").contains(MARKER));
    let run = repo.git_in(&worktree, &["commit", "--allow-empty", "-m", "x"]);
    assert_ne!(run.code, 0);
    assert!(run.text.contains("blocked-by-snowhook"), "{}", run.text);
}

#[test]
fn a_submodule_gets_its_own_hooks() {
    let library = Repo::with_config(&failing());
    library.commit_all("library");
    let repo = Repo::new();
    repo.git(&[
        "submodule",
        "add",
        "-q",
        library.root.to_str().unwrap(),
        "lib",
    ]);
    let submodule = repo.root.join("lib");
    repo.snowhook_in(&submodule, &["install"]).expect(0);
    assert!(
        repo.read(".git/modules/lib/hooks/pre-commit")
            .contains(MARKER)
    );
    assert!(!repo.exists(".git/hooks/pre-commit"));
    assert_ne!(
        repo.git_in(&submodule, &["commit", "--allow-empty", "-m", "x"])
            .code,
        0
    );
}

#[test]
fn install_from_a_subfolder_uses_the_repository_root() {
    let repo = Repo::with_config(&passing());
    fs::create_dir_all(repo.root.join("src/deep")).unwrap();
    repo.snowhook_in(&repo.root.join("src/deep"), &["install"])
        .expect(0);
    assert!(repo.exists(".git/hooks/pre-commit"));
}

#[test]
fn does_nothing_in_ci_unless_forced() {
    let repo = Repo::with_config(&passing());
    let ci = |args: &[&str]| -> common::Run {
        repo.command(common::BIN, &repo.root)
            .env("CI", "true")
            .args(args)
            .output()
            .unwrap()
            .into()
    };
    let text = ci(&["install"]).expect(0);
    assert!(text.contains("CI"), "{text}");
    assert!(!repo.exists(".git/hooks/pre-commit"));
    ci(&["install", "--force"]).expect(0);
    assert!(repo.exists(".git/hooks/pre-commit"));
}

#[test]
fn skips_quietly_outside_git() {
    let repo = Repo::new();
    let text = repo.snowhook_in(repo.home.path(), &["install"]).expect(0);
    assert!(text.contains("not a Git repository"), "{text}");
}

#[test]
fn fails_without_a_config_and_points_to_init() {
    let repo = Repo::new();
    let text = repo.snowhook(&["install"]).expect(2);
    assert!(text.contains("snowhook init"), "{text}");
}

#[test]
fn snowhook_0_skips_every_hook() {
    let repo = Repo::with_config(&failing());
    repo.snowhook(&["install"]).expect(0);
    let output = repo
        .command("git", &repo.root)
        .env("SNOWHOOK", "0")
        .args(["commit", "--allow-empty", "-m", "x"])
        .output()
        .unwrap();
    common::Run::from(output).expect(0);
}

/// Runs a commit with no SNOWHOOK_BIN, so the script has to find the program itself.
fn commit_searching_for_snowhook(repo: &Repo) -> common::Run {
    repo.command("git", &repo.root)
        .env_remove("SNOWHOOK_BIN")
        .args(["commit", "--allow-empty", "-m", "x"])
        .output()
        .unwrap()
        .into()
}

fn fake(repo: &Repo, path: &str) {
    repo.write_script(
        path,
        &format!("#!/bin/sh\necho \"found {path} $*\"\nexit 1\n"),
    );
}

#[test]
fn a_missing_program_fails_with_install_instructions() {
    let repo = Repo::with_config(&passing());
    repo.snowhook(&["install"]).expect(0);
    let run = commit_searching_for_snowhook(&repo);
    assert_ne!(run.code, 0);
    for hint in [
        "npm install -D snowhook",
        "uv add --dev snowhook",
        "cargo install snowhook",
        "SNOWHOOK=0",
    ] {
        assert!(run.text.contains(hint), "{}", run.text);
    }
}

#[test]
fn a_wrong_snowhook_bin_says_so() {
    let repo = Repo::with_config(&passing());
    repo.snowhook(&["install"]).expect(0);
    let output = repo
        .command("git", &repo.root)
        .env("SNOWHOOK_BIN", "/nowhere/snowhook")
        .args(["commit", "--allow-empty", "-m", "x"])
        .output()
        .unwrap();
    let run = common::Run::from(output);
    assert_ne!(run.code, 0);
    assert!(run.text.contains("SNOWHOOK_BIN"), "{}", run.text);
}

#[test]
fn looks_in_node_modules_then_venv() {
    let repo = Repo::with_config(&passing());
    repo.snowhook(&["install"]).expect(0);
    fake(&repo, ".venv/bin/snowhook");
    let text = commit_searching_for_snowhook(&repo).text;
    assert!(
        text.contains("found .venv/bin/snowhook run pre-commit"),
        "{text}"
    );
    fake(&repo, "node_modules/.bin/snowhook");
    let text = commit_searching_for_snowhook(&repo).text;
    assert!(
        text.contains("found node_modules/.bin/snowhook run pre-commit"),
        "{text}"
    );
}

#[test]
fn remembers_a_subfolder_that_holds_snowhook() {
    let repo = Repo::with_config(&passing());
    let folder = "it's a frontend";
    fake(&repo, &format!("{folder}/node_modules/.bin/snowhook"));
    repo.snowhook_in(&repo.root.join(folder), &["install"])
        .expect(0);
    let text = commit_searching_for_snowhook(&repo).text;
    assert!(
        text.contains(&format!("found {folder}/node_modules/.bin/snowhook")),
        "{text}"
    );

    // Installing again from the root must not forget it.
    repo.snowhook(&["install"]).expect(0);
    let text = commit_searching_for_snowhook(&repo).text;
    assert!(
        text.contains(&format!("found {folder}/node_modules/.bin/snowhook")),
        "{text}"
    );
}

#[test]
fn an_unmarked_hook_is_left_alone_by_uninstall_even_with_a_backup() {
    let repo = Repo::with_config(&passing());
    repo.write_script(".git/hooks/pre-commit", OWN_HOOK);
    repo.snowhook(&["install", "--force"]).expect(0);
    let other = "#!/bin/sh\n# another tool\n";
    repo.write_script(".git/hooks/pre-commit", other);
    make_executable(&repo.root.join(".git/hooks/pre-commit"));
    repo.snowhook(&["uninstall"]).expect(0);
    assert_eq!(repo.read(".git/hooks/pre-commit"), other);
    assert_eq!(repo.read(".git/hooks/pre-commit.snowhook-backup"), OWN_HOOK);
}
