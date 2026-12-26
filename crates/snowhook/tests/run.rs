mod common;

use std::fs;
use std::io::Write;
use std::process::Stdio;

use common::Run;
use common::{BIN, Repo, shell};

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
        "@at.txt",
        "$(touch pwned).txt",
        "it's.txt",
        "[id].txt",
        "i.txt",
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
        let shown = if name.starts_with(['-', '@']) {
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

const STAGES: &str = "stages_files = true\n";

#[test]
fn fails_when_a_pre_commit_command_stages_files() {
    let repo = Repo::with_config(&shell(
        "pre-commit",
        "fixer",
        "echo fixed > a.txt; echo new > new.txt; git add a.txt new.txt; git rm -q --cached gone.txt",
        "",
    ));
    for name in ["a.txt", "b.txt", "gone.txt"] {
        repo.write(name, "raw\n");
    }
    repo.git(&["add", "-A"]);
    let run = repo.git_in(&repo.root, &["commit", "-m", "x"]);
    assert_eq!(run.code, 0, "no hook is installed yet: {}", run.text);
    repo.snowhook(&["install"]).expect(0);
    repo.write("a.txt", "raw again\n");
    repo.write("b.txt", "raw again\n");
    let run = repo.git_in(&repo.root, &["commit", "-am", "y"]);
    assert_ne!(run.code, 0, "{}", run.text);
    let staged = run
        .text
        .split("what is staged")
        .nth(1)
        .unwrap_or_else(|| panic!("{}", run.text));
    for name in ["a.txt", "new.txt", "gone.txt"] {
        assert!(staged.contains(name), "{name}: {}", run.text);
    }
    assert!(!staged.contains("b.txt"), "{}", run.text);
    assert!(staged.contains("stages_files = true"), "{}", run.text);
}

#[test]
fn the_advice_after_staging_works_for_every_way_to_commit() {
    for how in [&["commit", "-am", "y"][..], &["commit", "-m", "y", "a.txt"]] {
        let repo = Repo::with_config(&shell(
            "pre-commit",
            "generator",
            "echo x > new.txt; git add new.txt",
            "",
        ));
        repo.write("a.txt", "raw\n");
        repo.commit_all("x");
        repo.snowhook(&["install"]).expect(0);
        repo.write("a.txt", "raw again\n");
        // Git drops what a hook stages here, so there is nothing to see in `git diff --cached`.
        let run = repo.git_in(&repo.root, how);
        assert_ne!(run.code, 0, "{}", run.text);
        assert!(
            run.text.contains("without `-a`") && !run.text.contains("--cached"),
            "{}",
            run.text
        );
        repo.git(&["add", "a.txt", "new.txt"]);
        let run = repo.git_in(&repo.root, &["commit", "-m", "y"]);
        assert_eq!(run.code, 0, "{}", run.text);
    }
}

#[test]
fn a_command_may_stage_files_when_the_config_says_so() {
    let fix =
        "echo fixed > a.txt; echo fixed > half.txt; git add a.txt half.txt; echo edit >> half.txt";
    for parallel in ["", "[hooks.pre-commit]\nparallel = true\n"] {
        let repo =
            Repo::with_config(&(parallel.to_owned() + &shell("pre-commit", "fixer", fix, STAGES)));
        repo.write("a.txt", "raw\n");
        repo.write("half.txt", "raw\n");
        repo.git(&["add", "-A"]);
        repo.write("half.txt", "raw\nedit\n");
        repo.snowhook(&["run", "pre-commit"]).expect(0);
        assert_eq!(repo.git(&["show", ":a.txt"]).trim(), "fixed");
    }
}

#[test]
fn permission_to_stage_covers_only_that_command() {
    let trusted = |line| shell("pre-commit", "trusted", line, STAGES);
    let other = |line| shell("pre-commit", "other", line, "");
    let stage = "echo $$ > a.txt; git add a.txt";
    for (config, expected) in [
        (other(stage) + &trusted("true"), "what is staged"),
        (trusted(stage) + &other(stage), "what is staged"),
        (
            trusted(stage) + &other("echo x > a.txt"),
            "changed these files",
        ),
        // It may stage its changes, not leave them behind.
        (trusted("echo x > a.txt"), "changed these files"),
    ] {
        let repo = Repo::with_config(&config);
        repo.write("a.txt", "raw\n");
        repo.git(&["add", "-A"]);
        let text = repo.snowhook(&["run", "pre-commit"]).expect(1);
        assert!(
            text.contains(expected) && text.contains("a.txt"),
            "{config}{text}"
        );
    }
}

#[test]
fn only_a_pre_commit_command_can_have_stages_files() {
    let repo = Repo::with_config(&shell("pre-push", "x", "true", STAGES));
    let text = repo.snowhook(&["run", "pre-push"]).expect(2);
    assert!(
        text.contains("snowhook.toml:") && text.contains("pre-commit"),
        "{text}"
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
    // Not through a pipe: on Windows the background process inherits it, which would keep this
    // test waiting even though Snowhook is done.
    let status = repo
        .command(BIN, &repo.root)
        .args(["run", "pre-commit"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    assert!(
        start.elapsed().as_secs() < 10,
        "waited for the background process"
    );
}

#[cfg(unix)]
#[test]
fn every_way_to_stop_ends_the_whole_process_tree() {
    // Ctrl+C, Ctrl+\\, a closed terminal, and `kill`.
    std::thread::scope(|scope| {
        for signal in ["-INT", "-QUIT", "-HUP", "-TERM"] {
            scope.spawn(move || stops_the_whole_process_tree(signal));
        }
    });
}

#[cfg(unix)]
fn stops_the_whole_process_tree(signal: &str) {
    use std::os::unix::process::ExitStatusExt;
    let repo = Repo::with_config(&shell(
        "pre-commit",
        "slow",
        "sh -c 'trap \"echo > cleaned; exit\" TERM; echo $$ > pid; sleep 30 & wait; echo > survived'; true",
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
        .args([signal, &child.id().to_string()])
        .status()
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(start.elapsed().as_secs() < 10);
    assert_eq!(output.status.signal(), None, "{signal} killed Snowhook");
    let run = Run::from(output);
    assert!(run.text.contains("interrupted"), "{}", run.text);
    run.expect(1);
    assert!(
        repo.exists("cleaned"),
        "{signal}: the command could not clean up"
    );
    let pid = fs::read_to_string(&pid_file).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(100));
    let alive = std::process::Command::new("kill")
        .args(["-0", pid.trim()])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success();
    assert!(!alive, "{signal}: the grandchild {pid} is still running");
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

#[test]
fn shell_lines_keep_their_quotes_and_backslashes() {
    let repo = Repo::with_config(&shell(
        "pre-commit",
        "x",
        r#"printf '<%s>' 'a\\b' "it's" 'say "hi"' '*' 'c:\dir\'"#,
        "",
    ));
    let text = repo.snowhook(&["run", "pre-commit", "-v"]).expect(0);
    assert!(
        text.contains(r#"<a\\b><it's><say "hi"><*><c:\dir\>"#),
        "{text}"
    );
}

#[test]
fn pre_push_sees_what_a_merge_commit_changed_by_hand() {
    let repo = repo_with_remote(&shell("pre-push", "names", PRINT_FILES, ""));
    repo.git(&["switch", "-q", "-c", "topic"]);
    repo.write("old.rs", "topic");
    repo.commit_all("topic");
    repo.git(&["switch", "-q", "main"]);
    repo.write("old.rs", "main");
    repo.write("main-only.rs", "main");
    repo.commit_all("main");
    repo.git(&["push", "-q", "--no-verify", "origin", "main", "topic"]);
    repo.git(&["switch", "-q", "topic"]);
    assert_ne!(repo.git_in(&repo.root, &["merge", "main"]).code, 0);
    repo.write("old.rs", "both");
    repo.commit_all("merged");
    let text = repo.git_in(&repo.root, &["push", "origin", "topic"]).text;
    assert!(text.contains("[old.rs]"), "{text}");
    assert!(
        !text.contains("main-only"),
        "the remote already has that commit: {text}"
    );
}

#[test]
fn pre_push_ignores_signature_output() {
    let repo = repo_with_remote(&shell("pre-push", "names", PRINT_FILES, ""));
    let key = repo.home.path().join("key");
    let made = repo
        .command("ssh-keygen", &repo.root)
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&key)
        .status()
        .unwrap();
    assert!(made.success());
    for (name, value) in [
        ("gpg.format", "ssh"),
        ("user.signingKey", key.to_str().unwrap()),
        ("commit.gpgSign", "true"),
        ("log.showSignature", "true"),
    ] {
        repo.git(&["config", name, value]);
    }
    repo.write("signed.txt", "x");
    repo.commit_all("signed");
    let text = repo.git_in(&repo.root, &["push", "origin", "main"]).text;
    assert!(text.contains("[signed.txt]"), "{text}");
}

#[test]
fn post_merge_after_a_squash_uses_the_staged_files() {
    let repo = Repo::with_config(&shell("post-merge", "names", PRINT_FILES, ""));
    repo.commit_all("first");
    repo.git(&["switch", "-q", "-c", "topic"]);
    repo.write("topic.txt", "x");
    repo.commit_all("topic");
    repo.git(&["switch", "-q", "main"]);
    repo.snowhook(&["install"]).expect(0);
    let text = repo
        .git_in(&repo.root, &["merge", "--squash", "topic"])
        .text;
    assert!(text.contains("[topic.txt]"), "{text}");
}

#[test]
fn switching_to_an_orphan_branch_works() {
    let repo = Repo::new();
    repo.write("a.txt", "x");
    repo.commit_all("first");
    repo.write(
        "snowhook.toml",
        &shell("post-checkout", "x", "true", "glob = \"**/*.txt\""),
    );
    repo.snowhook(&["install"]).expect(0);
    repo.git(&["switch", "--orphan", "fresh"]);
}

#[cfg(unix)]
#[test]
fn a_command_that_wants_the_terminal_fails_instead_of_hanging() {
    // Reading the terminal from a hook makes the system send this same signal.
    let repo = Repo::with_config(&shell(
        "pre-commit",
        "asks",
        "kill -TTIN $$; echo resumed",
        "",
    ));
    let start = std::time::Instant::now();
    let text = repo.snowhook(&["run", "pre-commit"]).expect(1);
    assert!(start.elapsed().as_secs() < 8);
    assert!(text.contains("tried to use the terminal"), "{text}");
}

#[test]
fn hook_arguments_are_never_read_as_shell_code() {
    let repo = Repo::with_config(&shell(
        "pre-rebase",
        "x",
        "cat <<END\n{hook_args}\nEND\necho {hook_args}",
        "",
    ));
    let text = repo
        .snowhook(&[
            "run",
            "pre-rebase",
            "-v",
            "--",
            "$(touch pwned)`touch pwned`",
            "'; touch pwned; '",
        ])
        .expect(0);
    assert!(
        text.contains("$(touch pwned)`touch pwned` '; touch pwned; '"),
        "{text}"
    );
    assert!(!repo.exists("pwned"));
}

#[test]
fn a_hook_argument_is_never_read_as_a_git_option() {
    let repo = Repo::with_config(&shell("post-checkout", "x", "true", "glob = \"*\""));
    repo.commit_all("first");
    repo.write("important", "keep me");
    repo.snowhook(&[
        "run",
        "post-checkout",
        "--",
        "--output=important",
        "HEAD",
        "1",
    ])
    .expect(2);
    assert_eq!(repo.read("important"), "keep me");
}

#[test]
fn pre_push_understands_a_source_with_spaces() {
    let repo = repo_with_remote(&shell("pre-push", "names", PRINT_FILES, ""));
    repo.write("new.txt", "x");
    repo.commit_all("add a file");
    let text = repo
        .git_in(
            &repo.root,
            &["push", "origin", "HEAD^{/add a}:refs/heads/x"],
        )
        .text;
    assert!(text.contains("[new.txt]"), "{text}");
}

#[cfg(unix)]
#[test]
fn an_edited_symlink_to_a_pipe_does_not_hang() {
    let repo = Repo::with_config(&shell("pre-commit", "x", "true", ""));
    std::os::unix::fs::symlink("elsewhere", repo.root.join("link")).unwrap();
    repo.commit_all("first");
    let pipe = repo.home.path().join("pipe");
    assert!(
        repo.command("mkfifo", &repo.root)
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    fs::remove_file(repo.root.join("link")).unwrap();
    std::os::unix::fs::symlink(&pipe, repo.root.join("link")).unwrap();
    let mut child = repo
        .command(BIN, &repo.root)
        .args(["run", "pre-commit"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed().as_secs() > 5 {
            child.kill().unwrap();
            panic!("Snowhook is reading the pipe");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[cfg(unix)]
#[test]
fn stopping_gives_every_process_time_to_finish_its_work() {
    // The inner process cleans up when asked. Its parent shell ends at once.
    let inner = "trap \"sleep 0.5; echo saved > file\" TERM; echo > ready; sleep 30 & wait; wait";
    let repo = Repo::with_config(&shell(
        "pre-commit",
        "slow",
        &format!("sh -c '{inner}'; true"),
        "",
    ));
    let mut child = repo
        .command(BIN, &repo.root)
        .args(["run", "pre-commit"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    while !repo.exists("ready") {
        assert!(start.elapsed().as_secs() < 10, "the command never started");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    std::process::Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(1));
    assert_eq!(repo.read("file"), "saved\n");
}

/// Commits `text` as a.js at a time that is `minute` minutes after midnight.
fn commit_at(repo: &Repo, minute: u32, args: &[&str]) {
    let output = repo
        .command("git", &repo.root)
        .args(["commit", "-q", "--no-verify", "-m", "x"])
        .args(args)
        .env(
            "GIT_COMMITTER_DATE",
            format!("2030-01-01T00:{minute:02}:00Z"),
        )
        .output()
        .unwrap();
    Run::from(output).expect(0);
}

#[test]
fn pre_push_checks_a_file_that_a_merge_kept() {
    let repo = repo_with_remote(&shell("pre-push", "names", PRINT_FILES, "glob = \"*.js\""));
    repo.write("a.js", "good");
    repo.commit_all("add");
    repo.git(&["push", "-q", "--no-verify", "origin", "main"]);
    repo.git(&["switch", "-q", "-c", "side"]);
    repo.write("a.js", "BAD");
    commit_at(&repo, 1, &["-a"]);
    repo.git(&["switch", "-q", "main"]);
    repo.git(&["rm", "-q", "a.js"]);
    commit_at(&repo, 2, &[]);
    assert_ne!(repo.git_in(&repo.root, &["merge", "side"]).code, 0);
    repo.git(&["add", "a.js"]);
    commit_at(&repo, 3, &[]);
    let run = repo.git_in(&repo.root, &["push", "origin", "main"]);
    assert!(run.text.contains("[a.js]"), "{}", run.text);
}

#[test]
fn pre_push_sees_the_first_commit_whatever_git_log_shows() {
    let repo = Repo::with_config(&shell("pre-push", "names", PRINT_FILES, "glob = \"*.js\""));
    let remote = repo.home.path().join("remote.git");
    repo.git(&["init", "-q", "--bare", remote.to_str().unwrap()]);
    repo.write("a.js", "x");
    repo.commit_all("first");
    repo.git(&["config", "log.showRoot", "false"]);
    repo.snowhook(&["install"]).expect(0);
    let run = repo.git_in(&repo.root, &["push", remote.to_str().unwrap(), "main"]);
    assert!(run.text.contains("[a.js]"), "{}", run.text);
}

#[test]
fn commands_in_a_worktree_cannot_change_the_repository_by_accident() {
    let make_repo = "d=$(mktemp -d) && cd \"$d\" && git init -q && echo x > junk && git add junk \
         && git commit -q -m \"TEST COMMIT\"";
    for hook in ["pre-push", "pre-commit"] {
        let repo = repo_with_remote(&shell(hook, "makes a repository", make_repo, ""));
        let linked = repo.home.path().join("linked");
        repo.git(&["worktree", "add", "-q", linked.to_str().unwrap()]);
        fs::write(linked.join("new.txt"), "x").unwrap();
        repo.git_in(&linked, &["add", "new.txt"]).expect(0);
        repo.git_in(&linked, &["commit", "-q", "-m", "mine"])
            .expect(0);
        repo.git_in(&linked, &["push", "-q", "origin", "linked"])
            .expect(0);
        let log = repo.git_in(&linked, &["log", "--format=%s"]).expect(0);
        assert_eq!(log.trim(), "mine\nfirst", "{hook}");
        assert_eq!(repo.git(&["config", "core.bare"]), "false", "{hook}");
    }
}

#[test]
fn staging_from_a_subfolder_works_in_a_worktree() {
    let repo = repo_with_remote(&shell(
        "pre-commit",
        "formats",
        "echo formatted > a.js; git add a.js",
        "cwd = \"web\"\nstages_files = true",
    ));
    let linked = repo.home.path().join("linked");
    repo.git(&["worktree", "add", "-q", linked.to_str().unwrap()]);
    fs::create_dir(linked.join("web")).unwrap();
    fs::write(linked.join("web/a.js"), "x").unwrap();
    repo.git_in(&linked, &["add", "-A"]).expect(0);
    repo.git_in(&linked, &["commit", "-q", "-m", "x"]).expect(0);
    let files = repo
        .git_in(&linked, &["show", "--format=", "HEAD", "web/a.js"])
        .expect(0);
    assert!(files.contains("+formatted"), "{files}");
    let left = repo.git_in(&linked, &["status", "--porcelain"]).expect(0);
    assert_eq!(left, "");
}

#[test]
fn a_folder_left_out_by_a_sparse_checkout_does_not_block() {
    let repo = Repo::with_config(&shell("pre-commit", "web", "exit 1", "cwd = \"web\""));
    repo.write("web/a.js", "x");
    repo.write("api/a.rs", "x");
    repo.commit_all("first");
    repo.git(&["sparse-checkout", "set", "api"]);
    repo.write("api/a.rs", "y");
    repo.git(&["add", "-A"]);
    let text = repo.snowhook(&["run", "pre-commit"]).expect(0);
    assert!(text.contains("skip  web  no matching files"), "{text}");
}

#[test]
fn the_warning_about_unstaged_edits_is_right_when_a_command_stages() {
    let repo = Repo::with_config(&shell(
        "pre-commit",
        "adds",
        "git add half.txt",
        "stages_files = true",
    ));
    repo.write("half.txt", "one\n");
    repo.git(&["add", "-A"]);
    repo.write("half.txt", "one\ntwo\n");
    let text = repo.snowhook(&["run", "pre-commit"]).expect(0);
    assert!(text.contains("unstaged edits"), "{text}");
    assert!(!text.contains("will not include them"), "{text}");
    assert!(text.contains("may add them to the commit"), "{text}");
}

#[test]
fn pushing_from_a_bare_repository_is_not_blocked() {
    let repo = repo_with_remote(&shell("pre-push", "x", "exit 1", ""));
    let bare = repo.home.path().join("bare.git");
    let other = repo.home.path().join("other.git");
    repo.git(&["clone", "-q", "--bare", ".", bare.to_str().unwrap()]);
    repo.git(&["init", "-q", "--bare", other.to_str().unwrap()]);
    fs::copy(
        repo.root.join(".git/hooks/pre-push"),
        bare.join("hooks/pre-push"),
    )
    .unwrap();
    let text = repo
        .git_in(&bare, &["push", other.to_str().unwrap(), "main"])
        .expect(0);
    assert!(text.contains("no working copy"), "{text}");
}

#[cfg(unix)]
#[test]
fn commands_find_the_tools_of_the_project_first() {
    for (folder, settings) in [
        (".venv/bin", ""),
        ("node_modules/.bin", "cwd = \"web\"\nshell = true"),
        ("web/.venv/bin", "cwd = \"web\""),
    ] {
        let repo = Repo::with_config(&format!(
            "[[hooks.pre-commit.commands]]\nname = \"t\"\nrun = \"mytool\"\n{settings}\n"
        ));
        for (place, text) in [("../bin", "global"), (folder, "of-the-project")] {
            repo.write_script(
                &format!("{place}/mytool"),
                &format!("#!/bin/sh\necho {text}\n"),
            );
        }
        repo.write("web/a.js", "x");
        repo.git(&["add", "web/a.js"]);
        let global = repo.home.path().join("bin");
        let path = format!("{}:{}", global.display(), std::env::var("PATH").unwrap());
        let mut command = repo.command(BIN, &repo.root);
        command.args(["run", "pre-commit", "-v"]).env("PATH", path);
        let text = Run::from(command.output().unwrap()).expect(0);
        assert!(text.contains("of-the-project"), "{folder}: {text}");
    }
}

#[cfg(unix)]
#[test]
fn links_are_not_passed_as_files() {
    let names = PRINT_FILES.trim_end_matches("; false");
    let repo = Repo::with_config(
        &(shell("pre-commit", "names", names, "")
            + &shell("pre-commit", "any", "echo ran", "glob = \"*.md\"")),
    );
    repo.write("a.md", "x");
    std::os::unix::fs::symlink("a.md", repo.root.join("link.md")).unwrap();
    repo.git(&["add", "a.md", "link.md"]);
    let text = repo.snowhook(&["run", "pre-commit", "-v"]).expect(0);
    assert!(
        text.contains("[a.md]") && !text.contains("[link.md]"),
        "{text}"
    );
    repo.git(&["rm", "-q", "--cached", "a.md"]);
    let text = repo.snowhook(&["run", "pre-commit", "-v"]).expect(0);
    assert!(text.contains("skip  names"), "{text}");
    assert!(text.contains("\nran"), "{text}");
}

#[test]
fn pre_push_leaves_out_a_file_that_git_no_longer_has() {
    let repo = repo_with_remote(&shell(
        "pre-push",
        "names",
        PRINT_FILES,
        "glob = \"*.json\"",
    ));
    repo.write("local.json", "{}");
    repo.commit_all("add");
    repo.git(&["rm", "-q", "--cached", "local.json"]);
    repo.write(".gitignore", "local.json\n");
    repo.commit_all("ignore");
    let text = repo
        .git_in(&repo.root, &["push", "origin", "main"])
        .expect(0);
    assert!(text.contains("skip  names"), "{text}");
}

#[test]
fn pushing_from_the_git_folder_does_not_skip_the_check() {
    let repo = repo_with_remote(&shell("pre-push", "x", "exit 1", ""));
    let run = repo.git_in(&repo.root.join(".git"), &["push", "origin", "main:other"]);
    assert_ne!(run.code, 0, "{}", run.text);
}

#[test]
fn a_command_in_a_worktree_sees_the_index_of_someones_script() {
    let repo = repo_with_remote(&shell(
        "pre-commit",
        "names",
        "echo \"staged: $(git diff --cached --name-only)\"; false",
        "",
    ));
    let linked = repo.home.path().join("linked");
    repo.git(&["worktree", "add", "-q", linked.to_str().unwrap()]);
    let index = repo.home.path().join("other/index");
    fs::create_dir(index.parent().unwrap()).unwrap();
    fs::write(linked.join("z"), "z").unwrap();
    let git = |args: &[&str]| {
        let mut command = repo.command("git", &linked);
        let output = command.args(args).env("GIT_INDEX_FILE", &index).output();
        Run::from(output.unwrap())
    };
    git(&["read-tree", "HEAD"]).expect(0);
    git(&["add", "z"]).expect(0);
    let run = git(&["commit", "-m", "z"]);
    assert!(run.text.contains("staged: z"), "{}", run.text);
}

#[test]
fn changes_in_a_folder_that_is_not_checked_out_say_how_to_get_it() {
    let repo = Repo::with_config(&shell("pre-commit", "web", "true", "cwd = \"web\""));
    repo.write("web/a.js", "x");
    repo.write("api/a.rs", "x");
    repo.commit_all("first");
    repo.write("web/a.js", "y");
    repo.commit_all("second");
    repo.git(&["sparse-checkout", "set", "api"]);
    repo.git(&["revert", "--no-commit", "HEAD"]);
    let _ = fs::remove_dir_all(repo.root.join("web"));
    let text = repo.snowhook(&["run", "pre-commit"]).expect(2);
    assert!(text.contains("git sparse-checkout add web"), "{text}");
}

#[test]
fn a_cwd_that_is_a_file_is_an_error() {
    let repo = Repo::with_config(&shell("pre-commit", "x", "true", "cwd = \"web\""));
    repo.write("web", "x");
    repo.commit_all("first");
    let text = repo.snowhook(&["run", "pre-commit"]).expect(2);
    assert!(text.contains("is not a folder"), "{text}");
    repo.snowhook(&["install"]).expect(0);
    repo.snowhook(&["doctor"]).expect(1);
}
