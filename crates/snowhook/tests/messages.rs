mod common;

use std::fs;
use std::io::Write;
use std::process::Stdio;

use common::{BIN, Repo, Run, shell};

const MESSAGES: &str = "[messages]\n";

fn commit(repo: &Repo, message: &str) -> Run {
    repo.git_in(&repo.root, &["commit", "--allow-empty", "-m", message])
}

#[test]
fn an_installed_commit_msg_hook_blocks_a_bad_message() {
    let repo = Repo::with_config(MESSAGES);
    repo.snowhook(&["install"]).expect(0);
    let run = commit(&repo, "Add login");
    assert_ne!(run.code, 0);
    assert!(run.text.contains("feat: add login"), "{}", run.text);
    commit(&repo, "feat: add login").expect(0);
}

#[test]
fn commit_msg_commands_run_after_the_message_check() {
    let repo = Repo::with_config(
        &(String::from(MESSAGES) + &shell("commit-msg", "extra", "cat {hook_args}; exit 1", "")),
    );
    repo.snowhook(&["install"]).expect(0);
    assert!(!commit(&repo, "Add login").text.contains("extra"));
    let run = commit(&repo, "feat: add login");
    assert_ne!(run.code, 0);
    assert!(run.text.contains("FAIL  extra"), "{}", run.text);
    assert!(run.text.contains("feat: add login"), "{}", run.text);
}

#[test]
fn installing_without_messages_keeps_the_check_for_other_branches() {
    let repo = Repo::with_config(MESSAGES);
    repo.snowhook(&["install"]).expect(0);
    assert!(repo.exists(".git/hooks/commit-msg"));
    let before = repo.read(".git/hooks/commit-msg");
    for config in ["", &common::shell("commit-msg", "x", "true", "")] {
        repo.write("snowhook.toml", config);
        repo.snowhook(&["install"]).expect(0);
        assert!(
            repo.read(".git/hooks/commit-msg")
                .contains("commit-msg --hook")
        );
    }
    repo.write("snowhook.toml", MESSAGES);
    commit(&repo, "bad").expect(1);
    repo.snowhook(&["uninstall"]).expect(0);
    repo.snowhook(&["install"]).expect(0);
    assert_eq!(repo.read(".git/hooks/commit-msg"), before);
}

#[test]
fn a_branch_without_messages_lets_the_commit_through() {
    let repo = Repo::with_config(MESSAGES);
    repo.snowhook(&["install"]).expect(0);
    for config in [Some(""), None] {
        match config {
            Some(text) => repo.write("snowhook.toml", text),
            None => fs::remove_file(repo.root.join("snowhook.toml")).unwrap(),
        }
        let text = commit(&repo, "anything").expect(0);
        assert!(text.contains("skipped"), "{text}");
    }
}

#[test]
fn commit_msg_works_by_hand_with_default_rules() {
    let repo = Repo::new();
    let file = repo.home.path().join("message");
    fs::write(&file, "Add login\n").unwrap();
    let path = file.to_str().unwrap();
    repo.snowhook_in(repo.home.path(), &["commit-msg", path])
        .expect(1);
    fs::write(&file, "feat: add login\n").unwrap();
    repo.snowhook_in(repo.home.path(), &["commit-msg", path])
        .expect(0);
    repo.snowhook(&["commit-msg", "missing-file"]).expect(2);
}

#[test]
fn the_configured_comment_character_is_used() {
    let repo = Repo::with_config(MESSAGES);
    repo.git(&["config", "core.commentChar", ";"]);
    repo.write("message", "; help text\nfeat: add login\n");
    repo.snowhook(&["commit-msg", "message"]).expect(0);
}

#[test]
fn a_merge_commit_passes() {
    let repo = Repo::with_config(MESSAGES);
    repo.commit_all("first");
    repo.git(&["switch", "-q", "-c", "topic"]);
    repo.commit_all("topic");
    repo.git(&["switch", "-q", "main"]);
    repo.commit_all("main");
    repo.snowhook(&["install"]).expect(0);
    repo.git(&["merge", "-q", "--no-ff", "--no-edit", "topic"]);
}

const BODY: &str = "[pr.body]\nenabled = true\nrequired_sections = [\"Summary\"]\nrequire_breaking_details = true\nignore_authors = [\"dependabot[bot]\"]\n";

fn event(repo: &Repo, title: &str, body: serde_json::Value, author: &str) -> Run {
    let path = repo.home.path().join("event.json");
    let event = serde_json::json!({ "pull_request": { "title": title, "body": body, "user": { "login": author } } });
    fs::write(&path, event.to_string()).unwrap();
    repo.command(BIN, &repo.root)
        .env("GITHUB_EVENT_PATH", path)
        .args(["pr", "--github-event"])
        .output()
        .unwrap()
        .into()
}

#[test]
fn a_title_can_be_checked_anywhere_without_a_config() {
    let repo = Repo::new();
    let outside = repo.home.path();
    repo.snowhook_in(outside, &["pr", "--title", "feat: add login"])
        .expect(0);
    let text = repo
        .snowhook_in(outside, &["pr", "--title", "Add login"])
        .expect(1);
    assert!(text.contains("feat: add login"), "{text}");
}

#[test]
fn title_and_body_problems_are_reported_together() {
    let repo = Repo::with_config(BODY);
    repo.write("body.md", "nothing");
    let text = repo
        .snowhook(&["pr", "--title", "Add login", "--body-file", "body.md"])
        .expect(1);
    assert!(text.contains("title") && text.contains("Summary"), "{text}");
}

#[test]
fn only_the_parts_given_are_checked() {
    let repo = Repo::with_config(BODY);
    repo.write("body.md", "## Summary\ntext");
    repo.snowhook(&["pr", "--title", "feat: x"]).expect(0);
    repo.snowhook(&["pr", "--body-file", "body.md"]).expect(0);
    repo.snowhook(&["pr"]).expect(2);
    repo.snowhook(&["pr", "--github-event", "--title", "feat: x"])
        .expect(2);
    repo.snowhook(&["pr", "--body-file", "missing.md"])
        .expect(2);
}

#[test]
fn the_body_can_come_from_stdin() {
    let repo = Repo::with_config(BODY);
    let with_stdin = |body: &str| -> Run {
        let mut child = repo
            .command(BIN, &repo.root)
            .args(["pr", "--body-file", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(body.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap().into()
    };
    with_stdin("## Summary\r\ntext\r\n").expect(0);
    with_stdin("").expect(1);
}

#[test]
fn the_body_is_not_checked_unless_enabled() {
    let repo = Repo::new();
    repo.write("body.md", "");
    let text = repo.snowhook(&["pr", "--body-file", "body.md"]).expect(0);
    assert!(text.contains("[pr.body]"), "{text}");
}

#[test]
fn reads_the_github_event() {
    let repo = Repo::with_config(BODY);
    event(&repo, "feat: x", "## Summary\r\ntext".into(), "me").expect(0);
    event(&repo, "feat: x", serde_json::Value::Null, "me").expect(1);
    event(&repo, "feat!: x", "## Summary\ntext".into(), "me").expect(1);
    event(
        &repo,
        "feat: $(touch pwned) `touch pwned`; touch pwned",
        "## Summary\n$(touch pwned)".into(),
        "me",
    )
    .expect(0);
    assert!(!repo.exists("pwned"));
}

#[test]
fn ignored_authors_skip_only_the_body() {
    let repo = Repo::with_config(BODY);
    event(&repo, "build: bump x", "".into(), "dependabot[bot]").expect(0);
    event(&repo, "Bump x", "".into(), "dependabot[bot]").expect(1);
    event(&repo, "build: bump x", "".into(), "someone").expect(1);
}

#[test]
fn a_missing_or_wrong_event_is_a_usage_error() {
    let repo = Repo::new();
    let text = repo.snowhook(&["pr", "--github-event"]).expect(2);
    assert!(text.contains("GITHUB_EVENT_PATH"), "{text}");
    let path = repo.home.path().join("push.json");
    fs::write(&path, "{\"ref\": \"refs/heads/main\"}").unwrap();
    let output = repo
        .command(BIN, &repo.root)
        .env("GITHUB_EVENT_PATH", path)
        .args(["pr", "--github-event"])
        .output()
        .unwrap();
    let text = Run::from(output).expect(2);
    assert!(text.contains("pull_request"), "{text}");
}

#[test]
fn templates_are_found_wherever_github_looks() {
    for path in [
        ".github/pull_request_template.md",
        ".github/PULL_REQUEST_TEMPLATE.md",
        "PULL_REQUEST_TEMPLATE.md",
        "docs/pull_request_template.md",
        ".github/PULL_REQUEST_TEMPLATE/feature.md",
    ] {
        let repo = Repo::with_config(BODY);
        repo.write(path, "## Summary\nWrite here.\n");
        repo.write("body.md", "## Summary\r\nWrite here.\r\n");
        let text = repo.snowhook(&["pr", "--body-file", "body.md"]).expect(1);
        assert!(text.contains("Summary"), "{path}: {text}");
    }
}

#[test]
fn json_output_has_a_stable_shape() {
    let repo = Repo::with_config(BODY);
    let json = |args: &[&str], code: i32| -> serde_json::Value {
        let output = repo
            .command(BIN, &repo.root)
            .args(["pr", "--format", "json"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code));
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let result = json(&["--title", "feature: add login"], 1);
    assert_eq!(result["passed"], false);
    assert_eq!(result["title"]["status"], "failed");
    assert_eq!(result["title"]["problems"][0]["rule"], "unknown-type");
    assert!(result["title"]["problems"][0]["message"].is_string());
    assert_eq!(result["title"]["suggestion"], "feat: add login");
    assert!(result["body"].is_null());

    repo.write("body.md", "## Summary\ntext");
    let result = json(&["--title", "feat: x", "--body-file", "body.md"], 0);
    assert_eq!(
        result,
        serde_json::json!({
            "passed": true,
            "title": { "status": "passed", "problems": [], "suggestion": null },
            "body": { "status": "passed", "problems": [], "suggestion": null },
        })
    );
    repo.write("snowhook.toml", "");
    assert_eq!(
        json(&["--body-file", "body.md"], 0)["body"]["status"],
        "skipped"
    );
}

#[test]
fn every_merge_is_allowed_whatever_its_message() {
    let repo = Repo::with_config(MESSAGES);
    repo.commit_all("first");
    repo.snowhook(&["install"]).expect(0);
    repo.git(&["switch", "-q", "-c", "topic"]);
    commit(&repo, "feat: topic").expect(0);
    repo.git(&["switch", "-q", "main"]);
    repo.git(&[
        "merge",
        "-q",
        "--no-ff",
        "-m",
        "Sync topic into main today",
        "topic",
    ]);
}

#[test]
fn a_first_line_with_a_hash_is_checked_when_git_keeps_it() {
    let repo = Repo::with_config(MESSAGES);
    repo.snowhook(&["install"]).expect(0);
    let run = commit(&repo, "# Add login\nfeat: x");
    assert_ne!(run.code, 0, "Git would use the first line: {}", run.text);
    commit(&repo, "feat: x\n\n## Summary\ntext").expect(0);
}

#[test]
fn squashing_commits_in_a_rebase_is_not_blocked() {
    let repo = Repo::with_config(MESSAGES);
    commit(&repo, "feat: first").expect(0);
    repo.snowhook(&["install"]).expect(0);
    for (file, message) in [
        ("a", "feat: a"),
        ("b", "squash! feat: a"),
        ("c", "fixup! feat: a"),
    ] {
        repo.write(file, "x");
        repo.git(&["add", file]);
        repo.git(&["commit", "-q", "-m", message]);
    }
    let output = repo
        .command("git", &repo.root)
        .args(["rebase", "-q", "-i", "--autosquash", "HEAD~3"])
        .env("GIT_SEQUENCE_EDITOR", "true")
        .env("GIT_EDITOR", "true")
        .output()
        .unwrap();
    Run::from(output).expect(0);
}

#[test]
fn a_byte_order_mark_is_ignored() {
    let repo = Repo::with_config("[pr.body]\nenabled = true\nrequired_sections = [\"Summary\"]\n");
    repo.write("body.md", "\u{feff}## Summary\r\ntext\r\n");
    repo.snowhook(&["pr", "--body-file", "body.md"]).expect(0);
    repo.write("message", "\u{feff}feat: add login\n");
    repo.snowhook(&["commit-msg", "message"]).expect(0);
}

#[test]
fn a_title_may_start_with_a_dash() {
    for title in ["- add login", "-x", "--help"] {
        let text = Repo::new().snowhook(&["pr", "--title", title]).expect(1);
        assert!(text.contains("must start with a type"), "{text}");
    }
}

#[test]
fn github_format_writes_annotations_and_the_job_summary() {
    let repo = Repo::with_config("[messages]\nscopes = [\"api\"]\n[pr.body]\nenabled = true\n");
    let summary = repo.home.path().join("summary.md");
    fs::write(&summary, "from an earlier step\n").unwrap();
    let run = |title: &str| {
        let output = repo
            .command(common::BIN, &repo.root)
            .args([
                "pr",
                "--format",
                "github",
                "--body-file",
                "-",
                "--title",
                title,
            ])
            .env("GITHUB_STEP_SUMMARY", &summary)
            .output()
            .unwrap();
        common::Run::from(output)
    };

    // GitHub decodes `%0A` as a new line, which could start another command.
    let text = run("feat(x%0A::stop-commands::y): add login").expect(1);
    let annotations: Vec<_> = text
        .lines()
        .filter(|line| line.contains("::error"))
        .collect();
    assert_eq!(
        annotations,
        [
            "::error title=Pull request title::unknown scope `x%250A::stop-commands::y`. Use one of: api"
        ]
    );
    let written = repo.read_path(&summary);
    assert!(written.starts_with("from an earlier step\n"), "{written}");
    assert!(written.contains("unknown scope"), "{written}");

    let text = run("feature(api): add login").expect(1);
    assert!(
        text.contains("Try this instead: feat(api): add login"),
        "{text}"
    );
    assert!(
        repo.read_path(&summary)
            .contains("```\nfeat(api): add login\n```")
    );

    let text = run("feat(api): add login").expect(0);
    assert!(!text.contains("::error"), "{text}");
    assert!(repo.read_path(&summary).contains("Pull request title: ok"));
}

#[test]
fn github_format_works_without_a_summary_file() {
    let repo = Repo::new();
    let text = repo
        .snowhook(&["pr", "--format", "github", "--title", "Add login"])
        .expect(1);
    assert!(
        text.contains("::error title=Pull request title::"),
        "{text}"
    );
}

/// Commits with a message that someone writes in an editor.
fn commit_in_editor(repo: &Repo, message: &str) -> Run {
    repo.write("../message", message);
    let output = repo
        .command("git", &repo.root)
        .args(["commit", "--allow-empty"])
        .env("GIT_EDITOR", "cp ../message")
        .output()
        .unwrap();
    output.into()
}

#[test]
fn lines_with_a_hash_from_an_editor_count_when_git_keeps_them() {
    let repo = Repo::with_config(MESSAGES);
    repo.snowhook(&["install"]).expect(0);
    let hash_first = "#12 Fix the crash\nfeat: b\n";
    commit_in_editor(&repo, hash_first).expect(0);
    assert_eq!(repo.git(&["log", "-1", "--format=%B"]), "feat: b");
    for mode in ["scissors", "whitespace", "verbatim"] {
        repo.git(&["config", "commit.cleanup", mode]);
        let run = commit_in_editor(&repo, hash_first);
        assert_ne!(run.code, 0, "{mode}: {}", run.text);
        commit_in_editor(&repo, "feat: c\n\n#12 is the issue\n").expect(0);
    }
    repo.git(&["config", "commit.cleanup", "scissors"]);
    let cut = "feat: d\n# ------------------------ >8 ------------------------\ndiff\n";
    commit_in_editor(&repo, cut).expect(0);
    repo.git(&["config", "commit.cleanup", "strip"]);
    commit_in_editor(&repo, hash_first).expect(0);
}

#[test]
fn running_the_commit_msg_hook_by_hand_points_to_the_message_check() {
    let repo = Repo::with_config(MESSAGES);
    repo.write("message", "Bad");
    let text = repo
        .snowhook(&["run", "commit-msg", "--", "message"])
        .expect(0);
    assert!(text.contains("snowhook commit-msg <file>"), "{text}");
}

#[test]
fn a_checked_message_is_not_called_skipped() {
    let repo = Repo::with_config(&format!(
        "{MESSAGES}\n{}",
        common::shell("commit-msg", "x", "true", "")
    ));
    repo.snowhook(&["install"]).expect(0);
    repo.write("snowhook.toml", MESSAGES);
    repo.snowhook(&["install"]).expect(0);
    let text = commit(&repo, "feat: a").expect(0);
    assert!(!text.contains("skipped"), "{text}");
    commit(&repo, "bad").expect(1);
}
