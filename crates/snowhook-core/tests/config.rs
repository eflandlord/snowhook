use snowhook_core::config::{Config, HookName};

const SPEC_EXAMPLE: &str = r#"
[hooks.pre-commit]
parallel = true

[[hooks.pre-commit.commands]]
name = "rustfmt"
run = "cargo fmt --all -- --check"
glob = "**/*.rs"

[[hooks.pre-commit.commands]]
name = "eslint"
run = "npx eslint {staged_files}"
glob = "**/*.{js,ts,tsx}"

[[hooks.pre-push.commands]]
name = "tests"
run = "cargo test"

[messages]
types = ["feat", "fix"]
scopes = []
require_scope = false
max_length = 72

[pr.body]
enabled = true
required_sections = ["Summary", "Testing"]
require_issue = false
require_checked = []
require_breaking_details = true
ignore_authors = ["dependabot[bot]", "renovate[bot]"]
"#;

fn error(text: &str) -> String {
    Config::parse(text, "snowhook.toml")
        .expect_err("the config should be rejected")
        .to_string()
}

fn command(extra: &str) -> String {
    format!("[[hooks.pre-commit.commands]]\nname = \"lint\"\n{extra}\n")
}

#[test]
fn reads_the_documented_example() {
    let config = Config::parse(SPEC_EXAMPLE, "snowhook.toml").unwrap();
    let pre_commit = &config.hooks[&HookName::PreCommit];
    assert!(pre_commit.parallel);
    assert_eq!(pre_commit.commands.len(), 2);
    assert_eq!(pre_commit.commands[0].name, "rustfmt");
    assert!(!config.hooks[&HookName::PrePush].parallel);
    let messages = config.messages.unwrap();
    assert_eq!(messages.types, ["feat", "fix"]);
    assert!(!messages.forbid_capital);
    assert!(!messages.forbid_full_stop);
    let body = config.pr.body;
    assert!(body.enabled);
    assert_eq!(body.required_sections, ["Summary", "Testing"]);
}

#[test]
fn an_empty_file_has_no_hooks_and_leaves_pr_body_checks_off() {
    let config = Config::parse("", "snowhook.toml").unwrap();
    assert!(config.hooks.is_empty());
    assert!(config.messages.is_none());
    assert!(!config.pr.body.enabled);
}

#[test]
fn an_empty_messages_table_uses_the_documented_defaults() {
    let messages = Config::parse("[messages]", "snowhook.toml")
        .unwrap()
        .messages
        .unwrap();
    assert_eq!(
        messages.types,
        [
            "feat", "fix", "docs", "refactor", "perf", "test", "build", "ci", "chore", "revert"
        ]
    );
    assert_eq!(messages.max_length, 72);
}

#[test]
fn an_unknown_key_reports_file_line_and_suggestion() {
    let message = error("[messages]\ntypes = [\"feat\"]\nmax_lenght = 80\n");
    assert!(message.contains("snowhook.toml:3:1"), "{message}");
    assert!(message.contains("unknown key `max_lenght`"), "{message}");
    assert!(message.contains("Did you mean `max_length`?"), "{message}");
}

#[test]
fn an_unknown_hook_reports_line_and_suggestion() {
    let message = error("\n[[hooks.pre-comit.commands]]\nname = \"a\"\nrun = \"b\"\n");
    assert!(message.contains("snowhook.toml:2:"), "{message}");
    assert!(message.contains("unknown hook `pre-comit`"), "{message}");
    assert!(message.contains("Did you mean `pre-commit`?"), "{message}");
}

#[test]
fn an_unknown_key_with_no_close_match_lists_the_valid_keys() {
    let message = error("[messages]\nzzz = 1\n");
    assert!(message.contains("Valid keys: "), "{message}");
    assert!(message.contains("`require_scope`"), "{message}");
}

#[test]
fn a_wrong_type_reports_the_line() {
    let message = error("[messages]\nmax_length = \"long\"\n");
    assert!(message.contains("snowhook.toml:2:14"), "{message}");
}

#[test]
fn broken_toml_reports_the_line() {
    let message = error("[messages]\nmax_length = \n");
    assert!(message.contains("snowhook.toml:2:"), "{message}");
}

#[test]
fn accepts_cwd_exclude_env_and_lists_of_globs() {
    let config = Config::parse(
        &command(
            "run = \"npx eslint\"\ncwd = \"frontend\"\nglob = [\"**/*.js\", \"**/*.ts\"]\nexclude = \"dist/**\"\nenv = { NODE_ENV = \"test\" }",
        ),
        "snowhook.toml",
    )
    .unwrap();
    let command = &config.hooks[&HookName::PreCommit].commands[0];
    assert_eq!(command.cwd.as_deref(), Some("frontend"));
    assert_eq!(command.env["NODE_ENV"], "test");
    assert!(command.files.matches("src/a.ts"));
    assert!(command.files.matches("a.js"));
    assert!(!command.files.matches("a.rs"));
    assert!(!command.files.matches("dist/a.js"));
}

#[test]
fn a_command_without_globs_matches_every_file() {
    let config = Config::parse(&command("run = \"x\""), "snowhook.toml").unwrap();
    let files = &config.hooks[&HookName::PreCommit].commands[0].files;
    assert!(files.matches("any/file.txt"));
    assert!(!files.has_glob());
}

#[test]
fn a_single_star_does_not_cross_folders() {
    let config = Config::parse(
        &command("run = \"x\"\nglob = \"src/*.rs\""),
        "snowhook.toml",
    )
    .unwrap();
    let files = &config.hooks[&HookName::PreCommit].commands[0].files;
    assert!(files.matches("src/lib.rs"));
    assert!(!files.matches("src/deep/lib.rs"));
}

#[test]
fn rejects_values_that_cannot_work() {
    for (extra, line, expected) in [
        ("run = \"  \"", 3, "`run` is empty"),
        ("run = \"echo 'oops\"", 3, "unclosed quote"),
        (
            "run = \"x\"\nglob = \"src/{a\"",
            4,
            "glob `src/{a` is not valid",
        ),
        (
            "run = \"x\"\ncwd = \"../other\"",
            4,
            "`cwd` must stay inside the repository",
        ),
        (
            "run = \"x\"\ncwd = \"/tmp\"",
            4,
            "`cwd` must stay inside the repository",
        ),
        (
            "run = \"eslint --files={staged_files}\"",
            3,
            "`{staged_files}` must stand on its own",
        ),
        (
            "shell = true\nrun = \"eslint \\\"{staged_files}\\\"\"",
            4,
            "`{staged_files}` must stand on its own",
        ),
        (
            "shell = true\nrun = \"sh -c 'echo {staged_files} end'\"",
            4,
            "`{staged_files}` must stand on its own",
        ),
        (
            "shell = true\nrun = 'echo \"a \\\" {hook_args} b\"'",
            4,
            "`{hook_args}` must stand on its own",
        ),
        (
            "run = \"eslint {staged_file}\"",
            3,
            "Did you mean `{staged_files}`?",
        ),
    ] {
        let message = error(&command(extra));
        assert!(message.contains(expected), "{extra}\n{message}");
        assert!(
            message.contains(&format!("snowhook.toml:{line}:")),
            "{extra}\n{message}"
        );
    }
}

#[test]
fn rejects_two_commands_with_the_same_name() {
    let text = format!("{}{}", command("run = \"x\""), command("run = \"y\""));
    let message = error(&text);
    assert!(message.contains("two commands named `lint`"), "{message}");
    assert!(message.contains("snowhook.toml:5:"), "{message}");
}

#[test]
fn braces_that_are_not_placeholders_are_left_alone() {
    Config::parse(&command("run = \"echo ${HOME} {a,b} {}\""), "snowhook.toml").unwrap();
}

#[test]
fn a_placeholder_after_a_closed_quote_is_fine() {
    for run in [
        r#"echo 'it' "is" {staged_files}"#,
        r"echo it\'s {staged_files}",
        r#"echo "\\" {staged_files}"#,
    ] {
        let text =
            format!("[[hooks.pre-commit.commands]]\nname = 'x'\nshell = true\nrun = '''{run}'''\n");
        Config::parse(&text, "snowhook.toml").unwrap();
    }
}

#[test]
fn rejects_globs_that_can_never_match() {
    for (glob, expected) in [
        ("[]", "has no pattern"),
        ("\"\"", "is empty"),
        ("[\"*.js\", \" \"]", "is empty"),
        ("\"./*.js\"", "must not start with `./`"),
        ("\"/a.js\"", "must not start with `/`"),
    ] {
        let message = error(&command(&format!("run = \"x\"\nglob = {glob}")));
        assert!(message.contains(expected), "{glob}\n{message}");
        assert!(message.contains("snowhook.toml:4:"), "{glob}\n{message}");
    }
    let message = error(&command("run = \"x\"\nexclude = \"./dist/**\""));
    assert!(message.contains("must not start with `./`"), "{message}");
    Config::parse(&command("run = \"x\"\nexclude = []"), "snowhook.toml").unwrap();
}

#[test]
fn rejects_message_rules_that_no_message_can_follow() {
    for (rule, expected) in [
        ("types = []", "at least one type"),
        (
            "types = [\"feat\", \"bug fix\"]",
            "`bug fix` cannot be a type",
        ),
        ("types = [\"\"]", "`` cannot be a type"),
        ("max_length = 0", "at least 1"),
    ] {
        let message = error(&format!("[messages]\n{rule}\n"));
        assert!(message.contains(expected), "{rule}\n{message}");
        assert!(message.contains("snowhook.toml:2:"), "{rule}\n{message}");
    }
}
