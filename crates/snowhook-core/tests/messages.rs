use snowhook_core::config::Messages;
use snowhook_core::messages::{Checked, check_commit, check_title};

fn rules(change: impl FnOnce(&mut Messages)) -> Messages {
    let mut rules = Messages::default();
    change(&mut rules);
    rules
}

fn title(text: &str) -> Checked {
    check_title(text, &Messages::default())
}

fn commit(text: &str) -> Checked {
    check_commit(text, &Messages::default(), Some("#"))
}

fn names(checked: &Checked) -> Vec<&'static str> {
    checked
        .problems
        .iter()
        .map(|problem| problem.rule)
        .collect()
}

#[test]
fn accepts_conventional_commits() {
    for text in [
        "feat: add login",
        "fix(api): handle empty reply",
        "feat!: drop Node 18",
        "refactor(core)!: rename Config",
        "docs: explain `snowhook run`: part two",
        "feat: ajouter l'écran d'accueil",
        "chore(deps-dev): bump x from 1 to 2",
        "feat: Add login.",
    ] {
        assert_eq!(names(&title(text)), [""; 0], "{text}");
        assert_eq!(names(&commit(text)), [""; 0], "{text}");
    }
}

#[test]
fn names_each_format_problem_and_shows_a_correction() {
    for (text, rule, suggestion) in [
        ("", "empty", None),
        ("   ", "empty", None),
        ("Add login", "missing-type", Some("feat: add login")),
        (
            "Fix the crash on start",
            "missing-type",
            Some("fix: the crash on start"),
        ),
        ("Fixed the crash", "missing-type", Some("fix: the crash")),
        (
            "Bug in the login",
            "missing-type",
            Some("fix: bug in the login"),
        ),
        (
            "Document the API",
            "missing-type",
            Some("feat: document the API"),
        ),
        ("API docs", "missing-type", Some("feat: API docs")),
        (
            "feature: add login",
            "unknown-type",
            Some("feat: add login"),
        ),
        (
            "bugfix(api): stop crash",
            "unknown-type",
            Some("fix(api): stop crash"),
        ),
        ("Feat: add login", "unknown-type", Some("feat: add login")),
        (
            "FIX(api): stop crash",
            "unknown-type",
            Some("fix(api): stop crash"),
        ),
        ("fxi: stop crash", "unknown-type", Some("fix: stop crash")),
        ("zebra: stop crash", "unknown-type", None),
        // One letter more or less can be another word.
        ("cli: stop crash", "unknown-type", None),
        ("core: stop crash", "unknown-type", None),
        ("rest: stop crash", "unknown-type", None),
        ("feat:add login", "missing-space", Some("feat: add login")),
        (
            "feat : add login",
            "misplaced-space",
            Some("feat: add login"),
        ),
        (
            "feat (ui): add login",
            "misplaced-space",
            Some("feat(ui): add login"),
        ),
        ("feat():  add login", "empty-scope", Some("feat: add login")),
        ("feat: ", "empty-description", None),
        ("feat(ui):", "empty-description", None),
    ] {
        let checked = title(text);
        assert_eq!(names(&checked), [rule], "{text}");
        assert_eq!(checked.suggestion.as_deref(), suggestion, "{text}");
    }
}

#[test]
fn every_problem_is_reported_at_once() {
    let rules = rules(|rules| {
        rules.require_scope = true;
        rules.forbid_capital = true;
        rules.forbid_full_stop = true;
    });
    let checked = check_title("feature: Add login.", &rules);
    assert_eq!(
        names(&checked),
        ["unknown-type", "missing-scope", "capital", "full-stop"]
    );
    assert_eq!(
        checked.suggestion.as_deref(),
        Some("feat(scope): add login")
    );
}

#[test]
fn scopes_are_limited_only_when_listed() {
    let rules = rules(|rules| rules.scopes = vec!["api".into(), "ui".into()]);
    assert_eq!(names(&check_title("feat(api): x", &rules)), [""; 0]);
    assert_eq!(names(&check_title("feat: x", &rules)), [""; 0]);
    assert_eq!(
        names(&check_title("feat(API): x", &rules)),
        ["unknown-scope"]
    );
    assert_eq!(check_title("feat(gui): x", &rules).suggestion, None);
    let checked = check_title("feat(aip): x", &rules);
    assert_eq!(names(&checked), ["unknown-scope"]);
    assert!(checked.problems[0].message.contains("api, ui"));
    assert_eq!(checked.suggestion.as_deref(), Some("feat(api): x"));
}

#[test]
fn length_counts_characters_and_ignores_a_pr_number() {
    let exact = format!("feat: {}", "é".repeat(66));
    assert_eq!(names(&title(&exact)), [""; 0]);
    assert_eq!(names(&title(&format!("{exact} (#12345)"))), [""; 0]);
    let checked = title(&format!("{exact}é"));
    assert_eq!(names(&checked), ["too-long"]);
    assert!(
        checked.problems[0].message.contains("73"),
        "{:?}",
        checked.problems
    );
    assert_eq!(names(&title(&format!("{exact} (#x)"))), ["too-long"]);
}

#[test]
fn optional_style_rules_are_off_by_default_and_spare_acronyms() {
    let rules = rules(|rules| {
        rules.forbid_capital = true;
        rules.forbid_full_stop = true;
    });
    for (text, expected) in [
        ("feat: add login", vec![]),
        ("feat: API key login", vec![]),
        ("feat: README, again", vec![]),
        ("feat: Add login", vec!["capital"]),
        ("feat: GitHub login", vec!["capital"]),
        ("feat: A login", vec!["capital"]),
        ("feat: add login.", vec!["full-stop"]),
        ("feat: add login. (#12)", vec!["full-stop"]),
    ] {
        assert_eq!(names(&check_title(text, &rules)), expected, "{text}");
    }
    assert_eq!(
        check_title("feat: add login. (#12)", &rules)
            .suggestion
            .as_deref(),
        Some("feat: add login (#12)")
    );
}

#[test]
fn git_generated_commits_are_allowed_locally() {
    for text in [
        "Merge branch 'topic'",
        "Merge branches 'a' and 'b'",
        "Merge pull request #12 from me/topic",
        "Merge remote-tracking branch 'origin/main' into topic",
        "Merge tag 'v1'",
        "Merge 1a2b3c4 into 5d6e7f8",
        "Revert \"feat: add login\"",
        "Reapply \"feat: add login\"",
        "fixup! feat: add login",
        "squash! whatever",
        "amend! feat: add login",
    ] {
        assert_eq!(names(&commit(text)), [""; 0], "{text}");
    }
    assert_eq!(names(&commit("Merge the login code")), ["missing-type"]);
    assert_eq!(names(&commit("Reverting things")), ["missing-type"]);
}

#[test]
fn pr_titles_allow_reverts_but_not_fixups() {
    assert_eq!(names(&title("Revert \"feat: add login\"")), [""; 0]);
    for (text, suggestion) in [
        ("fixup! feat: add login", "feat: add login"),
        ("squash! fixup! feat: add login", "feat: add login"),
        ("amend! feat: add login", "feat: add login"),
    ] {
        let checked = title(text);
        assert_eq!(names(&checked), ["fixup-title"], "{text}");
        assert_eq!(checked.suggestion.as_deref(), Some(suggestion));
    }
}

#[test]
fn the_body_needs_a_blank_line_before_it() {
    assert_eq!(names(&commit("feat: x\n\nbody\nmore")), [""; 0]);
    assert_eq!(names(&commit("feat: x\nbody")), ["missing-blank-line"]);
    assert_eq!(names(&commit("feat: x\r\n\r\nbody")), [""; 0]);
}

#[test]
fn comments_and_the_diff_below_the_scissors_are_ignored() {
    let text = "# please write a message\n\nfeat: add login\n# a comment\n\nbody #12\n# ------------------------ >8 ------------------------\ndiff --git a b\n";
    assert_eq!(names(&commit(text)), [""; 0]);
    assert_eq!(names(&commit("# only comments\n\n")), ["empty"]);
    let checked = check_commit("; note\nfeat: x\n", &Messages::default(), Some(";"));
    assert_eq!(names(&checked), [""; 0]);
}

#[test]
fn breaking_titles_are_recognised_even_with_other_problems() {
    assert!(title("feat!: x").breaking);
    assert!(title("feature(api)!: x").breaking);
    assert!(!title("feat: hello world!").breaking);
}

#[test]
fn a_suggestion_always_passes_the_same_check() {
    let strict = rules(|rules| {
        rules.require_scope = true;
        rules.forbid_capital = true;
        rules.forbid_full_stop = true;
    });
    for (text, problems, suggestion) in [
        (
            "Add login.",
            vec!["missing-type", "missing-scope", "capital", "full-stop"],
            Some("feat(scope): add login"),
        ),
        ("feat(api): x. .", vec!["full-stop"], Some("feat(api): x")),
    ] {
        let checked = check_title(text, &strict);
        assert_eq!(names(&checked), problems, "{text}");
        assert_eq!(checked.suggestion.as_deref(), suggestion, "{text}");
    }
    let fixup = check_title("fixup! Add login.", &strict);
    assert_eq!(fixup.suggestion.as_deref(), Some("feat(scope): add login"));

    let long = title(&format!("Add {}", "x".repeat(66)));
    assert_eq!(names(&long), ["missing-type"], "70 characters fit");
    assert_eq!(long.suggestion, None);
    let long = title(&format!("feature: {}", "x".repeat(70)));
    assert_eq!(names(&long), ["unknown-type", "too-long"]);
    assert_eq!(long.suggestion, None);
}

#[test]
fn a_type_that_is_already_there_is_not_added_again() {
    for text in [
        "feat(api) add login",
        "feat(api: add login",
        "[feat] add login",
        "feat - add login",
        "🎉 feat: add login",
        "JIRA-12 feat: add login",
        "feat：add login",
        "Fix",
    ] {
        let checked = title(text);
        assert_eq!(names(&checked), ["missing-type"], "{text}");
        assert_eq!(checked.suggestion, None, "{text}");
    }
    let spaced = title(" feat: add login");
    assert_eq!(names(&spaced), [""; 0], "GitHub removes the space");
    assert_eq!(
        commit(" feat: add login").suggestion.as_deref(),
        Some("feat: add login")
    );
}

#[test]
fn a_scope_list_is_not_shortened() {
    let rules = rules(|rules| rules.scopes = vec!["api".into(), "ui".into()]);
    let checked = check_title("feat(api,ui): x", &rules);
    assert_eq!(names(&checked), ["unknown-scope"]);
    assert_eq!(checked.suggestion, None);
}

#[test]
fn a_merge_of_an_address_is_a_merge() {
    assert_eq!(
        names(&commit("Merge https://github.com/eflandlord/snowhook")),
        [""; 0]
    );
}

#[test]
fn control_characters_are_shown_and_never_printed() {
    let rules = rules(|rules| rules.scopes = vec!["api".into()]);
    for text in [
        "feat(\u{1b}[2J\u{202e}\u{9b}\r): x",
        "\u{1b}]0;title\u{7}Add login\n::error::x",
    ] {
        let checked = check_title(text, &rules);
        let mut shown: Vec<_> = checked
            .problems
            .iter()
            .map(|problem| &problem.message)
            .collect();
        shown.extend(&checked.suggestion);
        for text in shown {
            assert!(
                !text.chars().any(|c| c.is_control() || c == '\u{202e}'),
                "{text:?}"
            );
        }
    }
}

#[test]
fn lines_with_a_hash_count_when_git_keeps_them() {
    let check = |text| names(&check_commit(text, &Messages::default(), None));
    assert_eq!(
        check("# Add login\nfeat: x"),
        ["missing-type", "missing-blank-line"]
    );
    assert_eq!(check("feat: x\n#12 is the issue"), ["missing-blank-line"]);
    assert_eq!(check("feat: x\n\n## Summary\ntext"), [""; 0]);
}

#[test]
fn a_breaking_mark_before_the_scope_is_moved_and_never_lost() {
    let checked = title("feat!(api): drop v1");
    assert_eq!(names(&checked), ["misplaced-mark"]);
    assert_eq!(checked.suggestion.as_deref(), Some("feat(api)!: drop v1"));
    assert!(checked.breaking);
    for text in ["feat!!: x", "feat! drop v1", "feat;x: y"] {
        assert_eq!(title(text).suggestion, None, "{text}");
    }
}

#[test]
fn only_what_git_writes_counts_as_a_merge() {
    for text in [
        "Merge duplicate code into helpers",
        "Merge duplicate code into helpers (#12)",
        "Merge add into main",
    ] {
        assert_eq!(names(&commit(text)), ["missing-type"], "{text}");
    }
}

#[test]
fn a_merge_of_a_path_or_an_address_passes() {
    for text in [
        "Merge ../up into main",
        "Merge /srv/up.git into main",
        "Merge git@example.com:up.git into main",
    ] {
        assert_eq!(names(&commit(text)), [""; 0], "{text}");
    }
}

#[test]
fn every_pr_number_at_the_end_is_left_out_of_the_length() {
    let exact = format!("feat: {}", "a".repeat(66));
    assert_eq!(names(&title(&format!("{exact} (#5) (#9)"))), [""; 0]);
}

#[test]
fn a_suggestion_keeps_names_and_words() {
    for (text, suggestion) in [
        ("GitHub login fails", "feat: GitHub login fails"),
        ("APIs return 500", "feat: APIs return 500"),
        ("Feature flags for login", "feat: feature flags for login"),
        ("Tests for login", "test: tests for login"),
        ("Fixes the crash", "fix: the crash"),
    ] {
        assert_eq!(title(text).suggestion.as_deref(), Some(suggestion));
    }
    let strict = rules(|rules| rules.forbid_capital = true);
    for text in ["feat: GitHub login", "GitHub login fails"] {
        assert_eq!(check_title(text, &strict).suggestion, None, "{text}");
    }
}

#[test]
fn a_fixup_title_never_suggests_control_characters() {
    assert_eq!(title("fixup! feat: a\u{1b}]0;evil\u{7}b").suggestion, None);
    assert_eq!(title("fixup! feat: a\n# heading").suggestion, None);
}
