mod common;

use std::fs;
use std::io::Write;
use std::process::Stdio;

use common::{BIN, Repo, Run, shell};

/// A shell line that prints each argument it received on its own line, in brackets.
const PRINT_FILES: &str = r#"for f in {staged_files}; do echo "[$f]"; done; false"#;

#[test]
fn shows_pass_fail_skip_and_output_only_for_failures() {
    let repo = Repo::with_config(
        &(String::from("[hooks.pre-commit]\nparallel = true\n")
            + &shell("pre-commit", "good", "echo quiet-output", "")
            + &shell("pre-commit", "bad", "echo loud-output; exit 3", "")
            + &shell("pre-commit", "rust", "true", "glob = \"**/*.rs\"")),
    );
    let text = repo.snowhook(&["run", "pre-commit"]).expect(1);
    assert!(text.contains("pass  good"), "{text}");
    assert!(text.contains("FAIL  bad"), "{text}");
    assert!(text.contains("skip  rust  no matching files"), "{text}");
    assert!(text.contains("loud-output"), "{text}");
    assert!(text.contains("exit code 3"), "{text}");
    assert!(!text.contains("quiet-output"), "{text}");
    assert!(text.contains("1 failed, 1 passed, 1 skipped"), "{text}");
}

#[test]
fn verbose_prints_the_output_of_passing_commands() {
    let repo = Repo::with_config(&shell("pre-commit", "good", "echo quiet-output", ""));
    let text = repo.snowhook(&["run", "pre-commit", "--verbose"]).expect(0);
    assert!(text.contains("quiet-output"), "{text}");
}

#[test]
fn stops_at_the_first_failure_when_running_in_order() {
    let repo = Repo::with_config(
        &(shell("pre-push", "first", "exit 1", "") + &shell("pre-push", "second", "touch ran", "")),
    );
    let text = repo.snowhook(&["run", "pre-push"]).expect(1);
    assert!(
        text.contains("skip  second  an earlier command failed"),
        "{text}"
    );
    assert!(!repo.exists("ran"));
}

#[test]
fn parallel_commands_really_overlap() {
    // Each command waits for a file that only the other one creates.
    let wait = |mine: &str, other: &str| {
        format!(
            "touch {mine}; i=0; while [ ! -e {other} ]; do i=$((i+1)); [ $i -gt 100 ] && exit 1; sleep 0.1; done"
        )
    };
    let repo = Repo::with_config(
        &(String::from("[hooks.pre-push]\nparallel = true\n")
            + &shell("pre-push", "a", &wait("a", "b"), "")
            + &shell("pre-push", "b", &wait("b", "a"), "")),
    );
    repo.snowhook(&["run", "pre-push"]).expect(0);
}

#[test]
fn staged_files_are_separate_arguments_whatever_their_name() {
    let repo = Repo::with_config(&shell(
        "pre-commit",
        "names",
        PRINT_FILES,
        "glob = \"**/*.txt\"",
    ));
    let mut names = vec![
        "plain.txt",
        "with space.txt",
        "-dash.txt",
        "$(touch pwned).txt",
        "it's.txt",
        "ünï.txt",
    ];
    if cfg!(unix) {
        names.extend([
            "quo\"te.txt",
            "new\nline.txt",
            "semi;touch pwned;.txt",
            "star*.txt",
        ]);
    }
    for name in &names {
        repo.write(name, "x");
    }
    repo.write("unstaged.txt", "x");
    repo.write("other.md", "x");
    let mut args = vec!["add", "--", "other.md"];
    args.extend(&names);
    repo.command("git", &repo.root)
        .args(&args)
        .env("GIT_LITERAL_PATHSPECS", "1")
        .status()
        .unwrap();

    let text = repo.snowhook(&["run", "pre-commit"]).expect(1);
    for name in names {
        let shown = if name.starts_with('-') {
            format!("[./{name}]")
        } else {
            format!("[{name}]")
        };
        assert!(text.contains(&shown), "{name:?} is missing from:\n{text}");
    }
    assert!(!text.contains("unstaged.txt"), "{text}");
    assert!(!text.contains("other.md"), "{text}");
    assert!(!repo.exists("pwned"));
}

#[test]
fn runs_without_a_shell_by_default() {
    let repo = Repo::with_config(
        "[[hooks.pre-commit.commands]]\nname = \"direct\"\nrun = \"git rev-parse --sq-quote $HOME 'a b' {staged_files} && false\"\n",
    );
    repo.write("my file.txt", "x");
    repo.git(&["add", "my file.txt"]);
    let text = repo.snowhook(&["run", "pre-commit", "--verbose"]).expect(0);
    assert!(
        text.contains("'$HOME' 'a b' 'my file.txt' '&&' 'false'"),
        "{text}"
    );
}

#[test]
fn an_unknown_program_is_a_clear_failure() {
    let repo = Repo::with_config(
        "[[hooks.pre-commit.commands]]\nname = \"x\"\nrun = \"no-such-program-here --flag\"\n",
    );
    let text = repo.snowhook(&["run", "pre-commit"]).expect(1);
    assert!(
        text.contains("`no-such-program-here` was not found"),
        "{text}"
    );
}

#[test]
fn a_deleted_file_triggers_whole_project_commands_only() {
    let repo = Repo::with_config(
        &(shell("pre-commit", "project", "true", "glob = \"**/*.txt\"")
            + &shell(
                "pre-commit",
                "files",
                "echo {staged_files}",
                "glob = \"**/*.txt\"",
            )),
    );
    repo.write("gone.txt", "x");
    repo.commit_all("first");
    repo.git(&["rm", "-q", "gone.txt"]);
    let text = repo.snowhook(&["run", "pre-commit"]).expect(0);
    assert!(text.contains("pass  project"), "{text}");
    assert!(text.contains("skip  files"), "{text}");
}

#[test]
fn all_files_uses_every_tracked_file() {
    let repo = Repo::with_config(&shell(
        "pre-commit",
        "names",
        PRINT_FILES,
        "glob = \"**/*.txt\"",
    ));
    repo.write("dir/tracked.txt", "x");
    repo.commit_all("first");
    repo.write("untracked.txt", "x");
    let text = repo.snowhook(&["run", "pre-commit"]).expect(0);
    assert!(text.contains("skip  names"), "{text}");
    let text = repo
        .snowhook(&["run", "pre-commit", "--all-files"])
        .expect(1);
    assert!(text.contains("[dir/tracked.txt]"), "{text}");
    assert!(!text.contains("untracked.txt"), "{text}");
}

#[test]
fn cwd_makes_globs_and_names_relative_to_that_folder() {
    let repo = Repo::with_config(&shell(
        "pre-commit",
        "names",
        "pwd; for f in {staged_files}; do echo \"[$f]\"; done; false",
        "cwd = \"frontend\"\nglob = \"src/*.ts\"",
    ));
    repo.write("frontend/src/a.ts", "x");
    repo.write("src/outside.ts", "x");
    repo.git(&["add", "-A"]);
    let text = repo.snowhook(&["run", "pre-commit"]).expect(1);
    assert!(text.contains("[src/a.ts]"), "{text}");
    assert!(text.contains("/frontend\n"), "{text}");
    assert!(!text.contains("outside"), "{text}");
}

#[test]
fn a_missing_cwd_is_a_config_error() {
    let repo = Repo::with_config(&shell("pre-commit", "x", "true", "cwd = \"nope\""));
    let text = repo.snowhook(&["run", "pre-commit"]).expect(2);
    assert!(text.contains("nope"), "{text}");
}

#[test]
fn env_and_exclude_are_applied() {
    let repo = Repo::with_config(&shell(
        "pre-commit",
        "x",
        "echo \"env=$GREETING\"; for f in {staged_files}; do echo \"[$f]\"; done; false",
        "exclude = [\"dist/**\"]\nenv = { GREETING = \"hello there\" }",
    ));
    repo.write("dist/built.js", "x");
    repo.write("src.js", "x");
    repo.git(&["add", "-A"]);
    let text = repo.snowhook(&["run", "pre-commit"]).expect(1);
    assert!(text.contains("env=hello there"), "{text}");
    assert!(text.contains("[src.js]"), "{text}");
    assert!(!text.contains("dist/built.js"), "{text}");
}

#[test]
fn warns_about_files_that_are_only_partly_staged() {
    let repo = Repo::with_config(&shell("pre-commit", "x", "true", ""));
    repo.write("half.txt", "one\n");
    repo.write("whole.txt", "one\n");
    repo.git(&["add", "-A"]);
    repo.write("half.txt", "one\ntwo\n");
    let text = repo.snowhook(&["run", "pre-commit"]).expect(0);
    assert!(text.contains("unstaged edits"), "{text}");
    assert!(text.contains("half.txt"), "{text}");
    assert!(!text.contains("whole.txt"), "{text}");
    assert_eq!(
        repo.read("half.txt"),
        "one\ntwo\n",
        "work must never be touched"
    );
}

#[test]
fn fails_when_a_pre_commit_command_changes_files() {
    let repo = Repo::with_config(&shell(
        "pre-commit",
        "fixer",
        "echo fixed > a.txt; echo more >> b.txt; echo new > untracked.txt",
        "",
    ));
    repo.write("a.txt", "raw\n");
    repo.write("b.txt", "raw\n");
    repo.write("c.txt", "raw\n");
    repo.git(&["add", "-A"]);
    // b.txt already has unstaged edits, so its further change must be noticed too.
    repo.write("b.txt", "raw\nedit\n");
    let staged = repo.git(&["ls-files", "-s"]);
    let text = repo.snowhook(&["run", "pre-commit"]).expect(1);
    let changed = text
        .split("changed these files")
        .nth(1)
        .unwrap_or_else(|| panic!("{text}"));
    assert!(
        changed.contains("a.txt") && changed.contains("b.txt"),
        "{text}"
    );
    assert!(
        !changed.contains("c.txt") && !changed.contains("untracked.txt"),
        "{text}"
    );
    assert!(text.contains("git add"), "{text}");
    assert_eq!(
        repo.git(&["ls-files", "-s"]),
        staged,
        "nothing may be staged for the user"
    );
}

#[test]
fn hook_arguments_are_passed_only_where_asked() {
    let repo = Repo::with_config(
        &(shell(
            "prepare-commit-msg",
            "with",
            "printf '<%s>' {hook_args}",
            "",
        ) + &shell("prepare-commit-msg", "without", "echo \"count=$#\"", "")
            + "[[hooks.prepare-commit-msg.commands]]\nname = \"direct\"\nrun = \"git rev-parse --sq-quote {hook_args}\"\n"),
    );
    let text = repo
        .snowhook(&[
            "run",
            "prepare-commit-msg",
            "--verbose",
            "--",
            ".git/MSG it's",
            "--flag",
        ])
        .expect(0);
    assert!(text.contains("<.git/MSG it's><--flag>"), "{text}");
    assert!(text.contains("count=0"), "{text}");
    assert!(text.contains(r"'.git/MSG it'\''s' '--flag'"), "{text}");
}

#[test]
fn a_hook_or_config_that_is_missing_lets_the_commit_through() {
    let repo = Repo::with_config(&shell("pre-commit", "x", "exit 1", ""));
    repo.snowhook(&["install"]).expect(0);
    repo.write("snowhook.toml", "");
    let run = repo.git_in(&repo.root, &["commit", "--allow-empty", "-m", "one"]);
    assert!(
        run.text.contains("no commands for pre-commit"),
        "{}",
        run.text
    );
    run.expect(0);
    fs::remove_file(repo.root.join("snowhook.toml")).unwrap();
    let run = repo.git_in(&repo.root, &["commit", "--allow-empty", "-m", "two"]);
    assert!(run.text.contains("no snowhook.toml"), "{}", run.text);
    run.expect(0);
}

#[test]
fn an_unknown_hook_name_is_a_usage_error() {
    let repo = Repo::with_config("");
    let text = repo.snowhook(&["run", "pre-comit"]).expect(2);
    assert!(text.contains("pre-commit"), "{text}");
}

#[test]
fn a_config_error_blocks_the_commit() {
    let repo = Repo::with_config(&shell("pre-commit", "x", "true", ""));
    repo.snowhook(&["install"]).expect(0);
    repo.write("snowhook.toml", "[mesages]\n");
    let run = repo.git_in(&repo.root, &["commit", "--allow-empty", "-m", "x"]);
    assert_ne!(run.code, 0);
    assert!(run.text.contains("snowhook.toml:1:"), "{}", run.text);
}

/// A repository with one pushed commit and a bare remote.
fn repo_with_remote(config: &str) -> Repo {
    let repo = Repo::with_config(config);
    let remote = repo.home.path().join("remote.git");
    repo.git(&["init", "-q", "--bare", remote.to_str().unwrap()]);
    repo.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    repo.write("old.rs", "x");
    repo.commit_all("first");
    repo.git(&["push", "-q", "--no-verify", "origin", "main"]);
    repo.snowhook(&["install"]).expect(0);
    repo
}

#[test]
fn pre_push_looks_at_the_files_in_the_pushed_commits() {
    let repo = repo_with_remote(
        &(shell("pre-push", "rust", "echo never", "glob = \"**/*.rs\"")
            + &shell("pre-push", "names", PRINT_FILES, "glob = \"**/*.py\"")),
    );
    repo.write("one.py", "x");
    repo.commit_all("second");
    repo.write("two.py", "x");
    repo.commit_all("third");
    repo.write("not-committed.py", "x");
    repo.git(&["add", "-A"]);
    let run = repo.git_in(&repo.root, &["push", "origin", "main"]);
    assert_ne!(run.code, 0);
    assert!(run.text.contains("skip  rust"), "{}", run.text);
    assert!(run.text.contains("[one.py]\n[two.py]"), "{}", run.text);
    assert!(!run.text.contains("not-committed"), "{}", run.text);

    // A branch the remote has never seen is compared with what the remote already has.
    repo.git(&["switch", "-q", "-c", "topic"]);
    let run = repo.git_in(&repo.root, &["push", "origin", "topic"]);
    assert!(run.text.contains("[one.py]\n[two.py]"), "{}", run.text);
    assert!(!run.text.contains("old.rs"), "{}", run.text);
}

#[test]
fn deleting_a_remote_branch_has_no_files() {
    let repo = repo_with_remote(&shell("pre-push", "rust", "exit 1", "glob = \"**/*.rs\""));
    repo.git(&["push", "-q", "--no-verify", "origin", "main:gone"]);
    repo.git(&["push", "-q", "origin", ":gone"]);
}

#[test]
fn every_pre_push_command_receives_what_git_sends_on_stdin() {
    let repo = repo_with_remote(
        &(shell("pre-push", "one", "cat > one.out", "")
            + &shell("pre-push", "two", "cat > two.out", "")),
    );
    repo.commit_all("second");
    repo.git(&["push", "-q", "origin", "main"]);
    assert!(
        repo.read("one.out").starts_with("refs/heads/main "),
        "{}",
        repo.read("one.out")
    );
    assert_eq!(repo.read("one.out"), repo.read("two.out"));
}

#[test]
fn post_checkout_and_post_merge_look_at_what_changed() {
    let repo = Repo::with_config(
        &(shell("post-checkout", "names", PRINT_FILES, "")
            + &shell("post-merge", "names", PRINT_FILES, "")),
    );
    repo.commit_all("first");
    repo.git(&["switch", "-q", "-c", "topic"]);
    repo.write("topic.txt", "x");
    repo.commit_all("topic");
    repo.git(&["switch", "-q", "main"]);
    repo.snowhook(&["install"]).expect(0);

    let text = repo.git_in(&repo.root, &["merge", "topic"]).text;
    assert!(
        text.contains("[topic.txt]") && !text.contains("[snowhook.toml]"),
        "{text}"
    );
    let text = repo.git_in(&repo.root, &["checkout", "HEAD~1"]).text;
    assert!(
        text.contains("skip  names"),
        "a deleted file has no name to pass: {text}"
    );
    let text = repo.git_in(&repo.root, &["checkout", "topic"]).text;
    assert!(
        text.contains("[topic.txt]") && !text.contains("[snowhook.toml]"),
        "{text}"
    );
}

#[test]
fn a_very_long_file_list_is_split_into_several_runs() {
    let repo = Repo::with_config(&shell(
        "pre-commit",
        "count",
        "echo \"$#\" >> counts.log; for f in {staged_files}; do echo \"$f\"; done >> names.log",
        "",
    ));
    let long = "n".repeat(120);
    for i in 0..1500 {
        repo.write(&format!("files/{i:04}-{long}.txt"), "");
    }
    repo.git(&["add", "files"]);
    repo.snowhook(&["run", "pre-commit"]).expect(0);
    let mut names: Vec<_> = repo.read("names.log").lines().map(str::to_owned).collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), 1500);
    assert!(repo.read("counts.log").lines().count() > 1);
}

#[test]
fn a_background_process_does_not_hold_up_the_hook() {
    let repo = Repo::with_config(&shell(
        "pre-commit",
        "daemon",
        "sleep 20 & echo started",
        "",
    ));
    let start = std::time::Instant::now();
    repo.snowhook(&["run", "pre-commit"]).expect(0);
    assert!(
        start.elapsed().as_secs() < 10,
        "waited for the background process"
    );
}

#[cfg(unix)]
#[test]
fn ctrl_c_stops_the_whole_process_tree() {
    use std::os::unix::process::ExitStatusExt;
    let repo = Repo::with_config(&shell(
        "pre-commit",
        "slow",
        "sh -c 'echo $$ > pid; sleep 30; echo > survived'; true",
        "",
    ));
    let child = repo
        .command(BIN, &repo.root)
        .args(["run", "pre-commit"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pid_file = repo.root.join("pid");
    let waiting = std::time::Instant::now();
    while !fs::read_to_string(&pid_file).is_ok_and(|text| text.ends_with('\n')) {
        assert!(
            waiting.elapsed().as_secs() < 10,
            "the command never started"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let start = std::time::Instant::now();
    std::process::Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(start.elapsed().as_secs() < 10);
    assert_eq!(output.status.signal(), None, "Snowhook must exit by itself");
    let run = Run::from(output);
    assert!(run.text.contains("interrupted"), "{}", run.text);
    run.expect(1);
    let pid = fs::read_to_string(&pid_file).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));
    let alive = std::process::Command::new("kill")
        .args(["-0", pid.trim()])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success();
    assert!(!alive, "the grandchild {pid} is still running");
}

#[test]
fn stdin_is_not_read_when_a_person_runs_pre_push() {
    let repo = Repo::with_config(&shell("pre-push", "x", "true", ""));
    let mut child = repo
        .command(BIN, &repo.root)
        .args(["run", "pre-push"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    // The pipe stays open. Reading it to the end would hang forever.
    let mut stdin = child.stdin.take().unwrap();
    let _ = stdin.write_all(b"");
    let start = std::time::Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(
            start.elapsed().as_secs() < 10,
            "Snowhook is waiting on stdin"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn the_first_commit_lists_its_files_in_a_sha256_repository() {
    let repo = Repo::new();
    fs::remove_dir_all(repo.root.join(".git")).unwrap();
    repo.git(&["init", "-q", "-b", "main", "--object-format=sha256"]);
    repo.write(
        "snowhook.toml",
        &shell("post-commit", "names", PRINT_FILES, ""),
    );
    repo.write("a.txt", "x");
    repo.commit_all("first");
    let text = repo.snowhook(&["run", "post-commit"]).expect(1);
    assert!(text.contains("[a.txt]\n[snowhook.toml]"), "{text}");
}
