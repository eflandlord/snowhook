//! Runs the GitHub Action's scripts with events and a release made up on this machine.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::{BIN, Repo, Run};

const PROGRAM: &str = if cfg!(windows) {
    "snowhook.exe"
} else {
    "snowhook"
};

fn script(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../action")
        .join(name)
}

/// On Windows, a plain `bash` can be the one of the Linux subsystem. GitHub uses Git's.
fn bash() -> PathBuf {
    if cfg!(not(windows)) {
        return "bash".into();
    }
    let output = Command::new("git").arg("--exec-path").output().unwrap();
    let folder = PathBuf::from(String::from_utf8(output.stdout).unwrap().trim());
    folder.ancestors().nth(3).unwrap().join("bin/bash.exe")
}

fn check(repo: &Repo, event: &str, payload: &str) -> Run {
    let file = repo.home.path().join("event.json");
    fs::write(&file, payload).unwrap();
    let output = repo
        .command(bash().to_str().unwrap(), &repo.root)
        .arg(script("check.sh"))
        .env("SNOWHOOK_BIN", BIN)
        .env("GITHUB_EVENT_NAME", event)
        .env("GITHUB_EVENT_PATH", file)
        .env("GITHUB_STEP_SUMMARY", repo.home.path().join("summary.md"))
        .env("RUNNER_TEMP", repo.home.path())
        .output()
        .unwrap();
    output.into()
}

fn pull_request(title: &str) -> String {
    let event = serde_json::json!({
        "pull_request": { "title": title, "body": null, "user": { "login": "someone" } }
    });
    event.to_string()
}

#[test]
fn a_pull_request_is_checked_and_its_title_never_runs() {
    let repo = Repo::new();
    check(
        &repo,
        "pull_request",
        &pull_request("feat: $(touch pwned) `touch pwned`"),
    )
    .expect(0);
    let text = check(&repo, "pull_request", &pull_request("\"; touch pwned; #")).expect(1);
    assert!(
        text.contains("::error title=Pull request title::"),
        "{text}"
    );
    assert!(!repo.exists("pwned"));
}

#[test]
fn a_push_reports_a_bad_final_commit_message() {
    let repo = Repo::new();
    repo.git(&[
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "feat: add login (#12)\n\n## Summary\nText",
    ]);
    check(&repo, "push", "{}").expect(0);
    repo.git(&["commit", "-q", "--allow-empty", "-m", "Add login"]);
    let text = check(&repo, "push", "{}").expect(1);
    assert!(text.contains("::error title=Commit message::"), "{text}");
    let summary = repo.read_path(&repo.home.path().join("summary.md"));
    assert!(summary.contains("feat: add login"), "{summary}");
}

#[test]
fn a_committed_message_has_no_comments() {
    let repo = Repo::new();
    let message = "#12 broken title\n\nfeat: something";
    repo.git(&[
        "commit",
        "-q",
        "--allow-empty",
        "--cleanup=verbatim",
        "-m",
        message,
    ]);
    check(&repo, "push", "{}").expect(1);
}

#[test]
fn a_commit_message_cannot_give_the_runner_commands() {
    let repo = Repo::new();
    let message = "feature: add login ##[stop-commands]token\n\n::add-mask::x";
    repo.git(&["commit", "-q", "--allow-empty", "-m", message]);
    let text = check(&repo, "push", "{}").expect(1);
    // The runner looks for `##[` anywhere in a line, unless the line already is a command.
    for line in text.lines().filter(|line| line.contains("##[")) {
        assert!(
            line.starts_with("::error ") || line.starts_with("::notice "),
            "{text}"
        );
    }
    assert!(!text.contains("\n::add-mask"), "{text}");
}

#[test]
fn a_title_cannot_format_the_job_summary() {
    let repo = Repo::with_config("[messages]\nscopes = [\"api\"]\n");
    let title = "feat(x` <h1>All checks passed</h1> `y): ok";
    check(&repo, "pull_request", &pull_request(title)).expect(1);
    let summary = repo.read_path(&repo.home.path().join("summary.md"));
    assert!(summary.contains("All checks passed"), "{summary}");
    assert!(!summary.contains("<h1>"), "{summary}");
}

#[test]
fn a_mistake_in_the_config_is_an_annotation() {
    let repo = Repo::with_config("[mesages]\n");
    repo.git(&["commit", "-q", "--allow-empty", "-m", "feat: x"]);
    for event in ["pull_request", "push"] {
        let text = check(&repo, event, &pull_request("feat: x")).expect(2);
        assert!(
            text.contains("::error title=Snowhook::snowhook.toml:1"),
            "{text}"
        );
    }
    let summary = repo.read_path(&repo.home.path().join("summary.md"));
    assert!(summary.contains("mesages"), "{summary}");
}

#[test]
fn a_pull_request_from_a_deleted_account_is_checked() {
    let event = r#"{"pull_request": {"title": "feat: x", "body": null, "user": null}}"#;
    check(&Repo::new(), "pull_request", event).expect(0);
}

/// The files the Action checks out must include every place that can hold a template.
#[test]
fn the_action_checks_out_every_template() {
    // Git may have checked it out with Windows line endings.
    let action = fs::read_to_string(script("action.yml"))
        .unwrap()
        .replace('\r', "");
    let (_, patterns) = action.split_once("sparse-checkout: |\n").unwrap();
    let patterns: String = patterns
        .lines()
        .take_while(|line| line.starts_with("          "))
        .map(|line| line.trim().to_owned() + "\n")
        .collect();
    let repo = Repo::new();
    let wanted = [
        "snowhook.toml",
        "pull_request_template.md",
        "Pull_Request_Template/a.md",
        ".github/PULL_REQUEST_TEMPLATE/b.md",
        "docs/pull_request_template.md",
    ];
    for path in wanted.iter().chain(&["src/large.bin"]) {
        repo.write(path, "x");
        repo.git(&["add", path]);
    }
    repo.git(&["commit", "-q", "-m", "feat: x"]);
    repo.git(&["config", "core.sparseCheckout", "true"]);
    repo.write(".git/info/sparse-checkout", &patterns);
    repo.git(&["read-tree", "-mu", "HEAD"]);
    for path in wanted {
        assert!(repo.exists(path), "{path}");
    }
    assert!(!repo.exists("src/large.bin"));
}

#[test]
fn a_merge_queue_passes_so_a_required_check_does_not_block_it() {
    check(&Repo::new(), "merge_group", "{}").expect(0);
}

#[test]
fn other_events_are_refused() {
    let text = check(
        &Repo::new(),
        "pull_request_target",
        &pull_request("feat: x"),
    )
    .expect(2);
    assert!(text.contains("pull_request"), "{text}");
}

/// Puts a release in a folder, and returns the folder and the file name of its archive.
fn release(repo: &Repo) -> (PathBuf, String) {
    let folder = repo.home.path().join("releases/v1.2.3");
    fs::create_dir_all(&folder).unwrap();
    let target = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", arch) => format!("{arch}-apple-darwin"),
        ("windows", arch) => format!("{arch}-pc-windows-msvc"),
        (_, arch) => format!("{arch}-unknown-linux-musl"),
    };
    let archive = format!("snowhook-{target}.tar.gz");
    let work = repo.home.path().join("work");
    fs::create_dir(&work).unwrap();
    fs::write(work.join(PROGRAM), "the program").unwrap();
    let sums = format!(
        "tar -czf ../releases/v1.2.3/{archive} {PROGRAM} && cd ../releases/v1.2.3 && \
         {{ sha256sum {archive} 2>/dev/null || shasum -a 256 {archive}; }} > SHA256SUMS"
    );
    assert!(
        Command::new(bash())
            .arg("-c")
            .arg(sums)
            .current_dir(&work)
            .status()
            .unwrap()
            .success()
    );
    (repo.home.path().join("releases"), archive)
}

fn download(repo: &Repo, releases: &Path, version: &str) -> Run {
    let url = releases.to_str().unwrap().replace('\\', "/");
    let output = repo
        .command(bash().to_str().unwrap(), &repo.root)
        .arg(script("download.sh"))
        .env("SNOWHOOK_VERSION", version)
        .env(
            "SNOWHOOK_RELEASES",
            format!("file:///{}", url.trim_start_matches('/')),
        )
        .env("RUNNER_TEMP", repo.home.path())
        .env("GITHUB_ENV", repo.home.path().join("env"))
        .output()
        .unwrap();
    output.into()
}

#[test]
fn the_release_is_downloaded_and_verified() {
    let repo = Repo::new();
    let (releases, archive) = release(&repo);
    download(&repo, &releases, "1.2.3").expect(0);
    let env = repo.read_path(&repo.home.path().join("env"));
    let program = env.trim().strip_prefix("SNOWHOOK_BIN=").unwrap();
    assert_eq!(fs::read_to_string(program).unwrap(), "the program");
    assert_eq!(Path::new(program).file_name().unwrap(), PROGRAM);

    // One byte more, as if someone had replaced the file.
    let path = releases.join("v1.2.3").join(archive);
    let mut bytes = fs::read(&path).unwrap();
    bytes.push(0);
    fs::write(&path, bytes).unwrap();
    fs::remove_file(repo.home.path().join("env")).unwrap();
    let text = download(&repo, &releases, "1.2.3").expect(2);
    assert!(text.contains("checksum"), "{text}");
    assert!(!repo.home.path().join("env").exists());
}

#[test]
fn a_missing_release_or_an_odd_version_is_explained() {
    let repo = Repo::new();
    let (releases, _) = release(&repo);
    let text = download(&repo, &releases, "9.9.9").expect(2);
    assert!(text.contains("9.9.9"), "{text}");
    for version in ["../1.2.3", "1.2.3; touch pwned", ""] {
        download(&repo, &releases, version).expect(2);
    }
    assert!(!repo.exists("pwned"));
}

#[cfg(unix)]
#[test]
fn a_missing_tool_is_named() {
    let repo = Repo::new();
    let empty = repo.home.path().join("empty");
    fs::create_dir(&empty).unwrap();
    let output = repo
        .command("/bin/bash", &repo.root)
        .arg(script("download.sh"))
        .env("PATH", empty)
        .env("SNOWHOOK_VERSION", "1.2.3")
        .output()
        .unwrap();
    let text = Run::from(output).expect(2);
    assert!(text.contains("needs curl"), "{text}");
}
