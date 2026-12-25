use snowhook_core::config::PrBody;
use snowhook_core::pr::check_body;

fn sections(names: &[&str]) -> PrBody {
    PrBody {
        enabled: true,
        required_sections: names.iter().map(|name| name.to_string()).collect(),
        ..PrBody::default()
    }
}

fn check(body: &str, rules: &PrBody, template: &str, breaking: bool) -> Vec<&'static str> {
    check_body(body, rules, &[template.to_owned()], breaking)
        .iter()
        .map(|problem| problem.rule)
        .collect()
}

const TEMPLATE: &str = "\
<!-- Thank you! -->
## Summary
<!-- What does this change do? -->

Describe your change here.

## Testing

- [ ] I ran the tests
- [ ] I tried it by hand

Closes #123
";

#[test]
fn a_filled_in_body_passes() {
    let body = "## Summary\nAdds a login page.\n\n## Testing\nRan `cargo test`.\n";
    assert_eq!(
        check(body, &sections(&["Summary", "Testing"]), TEMPLATE, false),
        [""; 0]
    );
}

#[test]
fn an_empty_body_misses_every_section() {
    let rules = sections(&["Summary", "Testing"]);
    let problems = check_body("", &rules, &[], false);
    assert_eq!(problems.len(), 2);
    assert!(
        problems[0].message.contains("## Summary"),
        "{:?}",
        problems[0]
    );
    assert!(
        problems
            .iter()
            .all(|problem| problem.rule == "missing-section")
    );
}

#[test]
fn an_unchanged_template_is_not_content() {
    let rules = sections(&["Summary", "Testing"]);
    assert_eq!(
        check(TEMPLATE, &rules, TEMPLATE, false),
        ["empty-section", "empty-section"]
    );
    // The editor on GitHub sends Windows line endings.
    let windows = TEMPLATE.replace('\n', "\r\n");
    assert_eq!(
        check(&windows, &rules, TEMPLATE, false),
        ["empty-section", "empty-section"]
    );
    assert_eq!(
        check(TEMPLATE, &rules, &windows, false),
        ["empty-section", "empty-section"]
    );
}

#[test]
fn ticking_a_template_checkbox_is_content() {
    let body = TEMPLATE
        .replace("- [ ] I ran", "- [x] I ran")
        .replace("Describe your change here.", "Adds login.");
    assert_eq!(
        check(&body, &sections(&["Summary", "Testing"]), TEMPLATE, false),
        [""; 0]
    );
}

#[test]
fn headings_match_whatever_their_level_case_or_formatting() {
    for heading in [
        "# summary",
        "#### SUMMARY",
        "## **Summary**",
        "## Summary ##",
        "## Summary:",
        "Summary\n-------",
    ] {
        assert_eq!(
            check(
                &format!("{heading}\n\ntext"),
                &sections(&["Summary"]),
                "",
                false
            ),
            [""; 0],
            "{heading}"
        );
    }
    for not_heading in [
        "Summary",
        "**Summary**",
        "##Summary",
        "## Summary of things",
    ] {
        assert_eq!(
            check(
                &format!("{not_heading}\n\ntext"),
                &sections(&["Summary"]),
                "",
                false
            ),
            ["missing-section"],
            "{not_heading}"
        );
    }
}

#[test]
fn a_section_ends_at_the_next_heading_of_its_level() {
    let rules = sections(&["Summary"]);
    assert_eq!(
        check("## Summary\n\n## Testing\ntext", &rules, "", false),
        ["empty-section"]
    );
    assert_eq!(
        check("## Summary\n### Details\ntext", &rules, "", false),
        [""; 0]
    );
    assert_eq!(
        check("## Summary\n### Details\n", &rules, "", false),
        ["empty-section"]
    );
}

#[test]
fn comments_and_punctuation_are_not_content_but_code_and_images_are() {
    let rules = sections(&["Testing"]);
    for (text, passes) in [
        ("<!-- ran the tests -->", false),
        ("<!-- one\n\ntwo -->", false),
        ("<!-- never closed\n\ntext", false),
        ("- \n- ", false),
        ("---", false),
        ("- [ ] ", false),
        ("<br>", false),
        ("```\ncargo test\n```", true),
        ("![shot](https://example.com/a.png)", true),
        ("<img width=\"10\" src=\"https://example.com/a.png\">", true),
        ("<!-- note --> ran it", true),
        ("| a | b |\n|---|---|\n| 1 | 2 |", true),
        ("👍", true),
        ("`<!--` is how a comment starts", true),
    ] {
        let found = check(&format!("## Testing\n\n{text}\n"), &rules, "", false);
        assert_eq!(found.is_empty(), passes, "{text}");
    }
}

#[test]
fn headings_checkboxes_and_issues_inside_code_do_not_count() {
    let body = "```md\n## Summary\ntext\n- [x] Tests\nCloses #1\n```\n\n    ## Summary\n    text\n\nand `Closes #2` too\n";
    let rules = PrBody {
        require_issue: true,
        require_checked: vec!["Tests".into()],
        ..sections(&["Summary"])
    };
    assert_eq!(
        check(body, &rules, "", false),
        ["missing-section", "missing-issue", "missing-checkbox"]
    );
}

#[test]
fn finds_issues_linked_with_a_closing_keyword() {
    let rules = PrBody {
        require_issue: true,
        ..sections(&[])
    };
    for (text, passes) in [
        ("Closes #123", true),
        ("closes: #123", true),
        ("This FIXED #1.", true),
        ("Resolves eflandlord/snow_hook.rs#12", true),
        ("Fixes https://github.com/owner/repo/issues/9", true),
        ("Fixes <https://github.com/owner/repo/issues/9>", true),
        ("- Resolve #4, close #5", true),
        ("Refs #123", false),
        ("#123", false),
        ("Closes 123", false),
        ("Closes #", false),
        ("Closes #abc", false),
        ("Closes #12abc", false),
        ("discloses #123", false),
        ("Fixes https://github.com/owner/repo/pull/9", false),
        ("Fixes the bug in #9", false),
        ("<!-- Closes #1 -->", false),
        ("", false),
    ] {
        assert_eq!(check(text, &rules, "", false).is_empty(), passes, "{text}");
    }
    assert_eq!(
        check(TEMPLATE, &rules, TEMPLATE, false),
        ["missing-issue"],
        "the template's example is not an answer"
    );
    assert_eq!(check("Closes #124", &rules, TEMPLATE, false), [""; 0]);
}

#[test]
fn required_checkboxes_must_be_ticked() {
    let rules = PrBody {
        require_checked: vec!["I ran `cargo test`".into()],
        ..sections(&[])
    };
    for (text, expected) in [
        ("- [x] I ran `cargo test`", vec![]),
        ("* [X] i ran cargo test", vec![]),
        ("1. [x] I ran **cargo test**", vec![]),
        ("- [ ] I ran `cargo test`", vec!["unticked-checkbox"]),
        ("- [x] something else", vec!["missing-checkbox"]),
        ("[x] I ran `cargo test`", vec!["missing-checkbox"]),
        ("- [x] I ran `cargo test`\n  - [ ] nested", vec![]),
    ] {
        assert_eq!(check(text, &rules, "", false), expected, "{text}");
    }
}

#[test]
fn breaking_changes_need_details() {
    let rules = PrBody {
        require_breaking_details: true,
        ..sections(&[])
    };
    for (text, passes) in [
        ("", false),
        ("## Breaking changes\n", false),
        ("## Breaking changes\nRename `a` to `b`.", true),
        ("BREAKING CHANGE: rename a to b", true),
        ("BREAKING-CHANGE: rename a to b", true),
        ("BREAKING CHANGE:", false),
        ("`BREAKING CHANGE: x`", false),
        ("breaking change: x", false),
    ] {
        assert_eq!(check(text, &rules, "", true).is_empty(), passes, "{text}");
    }
    assert_eq!(
        check("", &rules, "", false),
        [""; 0],
        "only when the title is breaking"
    );
}
