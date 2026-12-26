//! Checks commit messages and PR titles against Conventional Commits and `[messages]`.

use crate::config::Messages;

/// One thing to fix. `rule` is a fixed name for programs, `message` is for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub rule: &'static str,
    pub message: String,
}

impl Problem {
    pub(crate) fn new(rule: &'static str, message: impl Into<String>) -> Self {
        let message = message.into();
        // Messages quote titles from strangers. Raw control characters could rewrite the terminal.
        let message = message
            .chars()
            .flat_map(|c| {
                let (shown, escaped) = if is_hidden_control(c) {
                    (None, Some(c.escape_unicode()))
                } else {
                    (Some(c), None)
                };
                shown.into_iter().chain(escaped.into_iter().flatten())
            })
            .collect();
        Problem { rule, message }
    }
}

/// Control characters, and those that make text read in another order than it is written.
fn is_hidden_control(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[derive(Debug, Default)]
pub struct Checked {
    pub problems: Vec<Problem>,
    /// The first line with its problems corrected, when that needs no guessing.
    pub suggestion: Option<String>,
    /// The type or scope is followed by `!`.
    pub breaking: bool,
}

const FIXUPS: [&str; 3] = ["fixup! ", "squash! ", "amend! "];

/// Checks the title of a pull request.
pub fn check_title(title: &str, rules: &Messages) -> Checked {
    let title = title.trim();
    if is_revert(title) {
        return Checked::default();
    }
    if let Some(prefix) = FIXUPS.iter().find(|prefix| title.starts_with(**prefix)) {
        let mut rest = title;
        while let Some(shorter) = FIXUPS.iter().find_map(|prefix| rest.strip_prefix(prefix)) {
            rest = shorter;
        }
        let message = format!(
            "`{}` commits are meant to be folded into another commit, so they cannot be a PR title",
            prefix.trim_end()
        );
        let inner = check_header(rest, rules);
        let suggestion = if inner.problems.is_empty() {
            Some(rest.to_owned()).filter(|rest| !rest.contains(is_hidden_control))
        } else {
            inner.suggestion
        };
        return Checked {
            problems: vec![Problem::new("fixup-title", message)],
            suggestion,
            breaking: inner.breaking,
        };
    }
    check_header(title, rules)
}

/// Checks a commit message file. `comment` starts the lines that Git will remove, if it will.
pub fn check_commit(text: &str, rules: &Messages, comment: Option<&str>) -> Checked {
    let is_comment = |line: &str| comment.is_some_and(|comment| line.starts_with(comment));
    let mut lines = comment
        .map_or(text, |comment| above_scissors(text, comment))
        .lines()
        .filter(|line| !is_comment(line))
        .map(str::trim_end)
        .skip_while(|line| line.is_empty());
    let header = lines.next().unwrap_or_default();
    if is_merge(header)
        || is_revert(header)
        || FIXUPS.iter().any(|prefix| header.starts_with(prefix))
    {
        return Checked::default();
    }
    let mut checked = check_header(header, rules);
    if lines.next().is_some_and(|line| !line.is_empty()) {
        checked.problems.push(Problem::new(
            "missing-blank-line",
            "the second line must be empty, to separate the first line from the details below it",
        ));
    }
    checked
}

/// The part of a message that Git keeps when it cuts it at a line with scissors, `>8`.
pub fn above_scissors<'a>(text: &'a str, comment: &str) -> &'a str {
    let mut end = 0;
    for line in text.split_inclusive('\n') {
        let rest = line.strip_prefix(comment).map(str::trim_end);
        if rest == Some(" ------------------------ >8 ------------------------") {
            break;
        }
        end += line.len();
    }
    &text[..end]
}

fn is_merge(header: &str) -> bool {
    header.strip_prefix("Merge ").is_some_and(|rest| {
        let known = [
            "branch ",
            "branches ",
            "remote-tracking branch",
            "tag ",
            "tags ",
            "commit ",
            "commits ",
            "pull request ",
        ];
        known.iter().any(|start| rest.starts_with(start))
            // GitHub's own merges name two commits. Other text with "into" is someone's title.
            || rest
                .split_once(" into ")
                .is_some_and(|(from, _)| is_commit_id(from) || is_address(from))
            || rest.contains("://")
    })
}

/// A path or `host:path`, which `git pull` puts in its message as someone typed it.
fn is_address(text: &str) -> bool {
    !text.contains(' ') && (text.starts_with(['.', '/']) || text.contains(':'))
}

fn is_commit_id(word: &str) -> bool {
    word.len() >= 7 && word.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn is_revert(header: &str) -> bool {
    ["Revert \"", "Reapply \""]
        .iter()
        .any(|start| header.starts_with(start))
}

/// Words people use in place of a type.
const ALIASES: [(&str, &str); 14] = [
    ("feature", "feat"),
    ("features", "feat"),
    ("add", "feat"),
    ("bug", "fix"),
    ("bugfix", "fix"),
    ("hotfix", "fix"),
    ("fixes", "fix"),
    ("fixed", "fix"),
    ("doc", "docs"),
    ("documentation", "docs"),
    ("tests", "test"),
    ("performance", "perf"),
    ("refactoring", "refactor"),
    ("chores", "chore"),
];

fn check_header(header: &str, rules: &Messages) -> Checked {
    let mut checked = draft(header, rules);
    checked.suggestion = checked.suggestion.filter(|suggestion| {
        !suggestion.contains(is_hidden_control) && draft(suggestion, rules).problems.is_empty()
    });
    checked
}

/// Like [`check_header`], but the suggestion may still have a problem, such as its length.
fn draft(header: &str, rules: &Messages) -> Checked {
    if header.trim().is_empty() {
        return Checked {
            problems: vec![Problem::new("empty", "it is empty")],
            ..Checked::default()
        };
    }
    let (text, pr_number) = split_pr_number(header);
    let mut problems = Vec::new();
    let Some(prefix) = Prefix::parse(text) else {
        problems.push(Problem::new(
            "missing-type",
            format!(
                "it must start with a type and a colon, such as `{}: `",
                example_type(rules)
            ),
        ));
        let mut suggestion = None;
        if let Some(guess) = guess_type(text, rules) {
            // The rest of the rules apply to the text as well, so report everything at once.
            let inner = draft(&guess, rules);
            suggestion = inner
                .suggestion
                .or(Some(guess))
                .map(|text| text + pr_number);
            let others = inner.problems.into_iter();
            problems.extend(others.filter(|problem| problem.rule != "too-long"));
        }
        check_length(text, rules, &mut problems);
        return Checked {
            problems,
            suggestion,
            breaking: false,
        };
    };

    // `None` once something is wrong that only a person can fix.
    let mut fixed_type = Some(prefix.kind.to_owned());
    if !rules.types.iter().any(|kind| kind == prefix.kind) {
        fixed_type = closest_type(prefix.kind, rules);
        problems.push(Problem::new(
            "unknown-type",
            format!(
                "unknown type `{}`. Use one of: {}",
                prefix.kind,
                rules.types.join(", ")
            ),
        ));
    }

    let mut fixed_scope = Some(prefix.scope.map(str::to_owned));
    match prefix.scope.map(str::trim) {
        Some("") => {
            problems.push(Problem::new(
                "empty-scope",
                "the brackets after the type are empty",
            ));
            fixed_scope = Some(None);
        }
        Some(scope)
            if !rules.scopes.is_empty() && !rules.scopes.iter().any(|known| known == scope) =>
        {
            fixed_scope = closest_scope(scope, rules).map(Some);
            problems.push(Problem::new(
                "unknown-scope",
                format!(
                    "unknown scope `{scope}`. Use one of: {}",
                    rules.scopes.join(", ")
                ),
            ));
        }
        _ => {}
    }
    if rules.require_scope && prefix.scope.is_none_or(|scope| scope.trim().is_empty()) {
        problems.push(Problem::new(
            "missing-scope",
            format!(
                "it needs a scope in brackets after the type, such as `{}(scope): `",
                example_type(rules)
            ),
        ));
        fixed_scope = Some(Some(
            rules
                .scopes
                .first()
                .cloned()
                .unwrap_or_else(|| "scope".into()),
        ));
    }
    if prefix.misplaced_mark {
        problems.push(Problem::new(
            "misplaced-mark",
            "the `!` must come after the scope, right before the colon",
        ));
    }
    if prefix.misplaced_space {
        problems.push(Problem::new(
            "misplaced-space",
            "there must be no space before the colon",
        ));
    }

    let mut description = prefix.description.trim().to_owned();
    if description.is_empty() {
        problems.push(Problem::new(
            "empty-description",
            "there is no description after the colon",
        ));
    } else {
        if !prefix.description.starts_with(' ') {
            problems.push(Problem::new(
                "missing-space",
                "there must be a space after the colon",
            ));
        }
        if rules.forbid_capital && starts_with_capital(&description) {
            problems.push(Problem::new(
                "capital",
                "the description must not start with a capital letter",
            ));
            description = lower_first(&description);
        }
        if rules.forbid_full_stop && description.ends_with('.') {
            problems.push(Problem::new(
                "full-stop",
                "the description must not end with a full stop",
            ));
            description = description.trim_end_matches(['.', ' ']).to_owned();
        }
    }
    check_length(text, rules, &mut problems);

    let only_length = problems.iter().all(|problem| problem.rule == "too-long");
    let suggestion = match (fixed_type, fixed_scope) {
        (Some(kind), Some(scope)) if !only_length && !description.is_empty() => {
            let scope = scope
                .map(|scope| format!("({})", scope.trim()))
                .unwrap_or_default();
            let breaking = if prefix.breaking { "!" } else { "" };
            Some(format!("{kind}{scope}{breaking}: {description}{pr_number}"))
        }
        _ => None,
    };
    Checked {
        problems,
        suggestion,
        breaking: prefix.breaking,
    }
}

/// The parts of `type(scope)!: description`.
struct Prefix<'a> {
    kind: &'a str,
    scope: Option<&'a str>,
    breaking: bool,
    /// The `!` is before the scope, as in `type!(scope): description`.
    misplaced_mark: bool,
    misplaced_space: bool,
    description: &'a str,
}

impl<'a> Prefix<'a> {
    fn parse(text: &'a str) -> Option<Self> {
        let end = text.find(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_'))?;
        let (kind, rest) = text.split_at(end);
        if kind.is_empty() {
            return None;
        }
        let mut spaced = false;
        let mut skip_space = |rest: &'a str| {
            let trimmed = rest.trim_start_matches(' ');
            spaced |= trimmed.len() != rest.len();
            trimmed
        };
        let mut rest = skip_space(rest);
        let mut scope = None;
        let after_mark = rest
            .strip_prefix('!')
            .map(|rest| rest.trim_start_matches(' '));
        let after_mark = after_mark.filter(|rest| rest.starts_with('('));
        rest = after_mark.unwrap_or(rest);
        if let Some(inside) = rest.strip_prefix('(') {
            let (found, after) = inside.split_once(')')?;
            scope = Some(found);
            rest = skip_space(after);
        }
        let has_mark = rest.starts_with('!');
        if has_mark {
            rest = skip_space(&rest[1..]);
        }
        let description = rest.strip_prefix(':')?;
        Some(Prefix {
            kind,
            scope,
            breaking: has_mark || after_mark.is_some(),
            misplaced_mark: after_mark.is_some(),
            misplaced_space: spaced,
            description,
        })
    }
}

/// Splits off the ` (#123)` that GitHub adds when it squashes a pull request. A title that was
/// squashed before, such as that of a backport, has several.
fn split_pr_number(header: &str) -> (&str, &str) {
    let mut text = header;
    while let Some(start) = text.rfind(" (#").filter(|start| {
        text[start + 3..].strip_suffix(')').is_some_and(|number| {
            !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
        })
    }) {
        text = &text[..start];
    }
    header.split_at(text.len())
}

fn check_length(text: &str, rules: &Messages, problems: &mut Vec<Problem>) {
    let length = text.chars().count();
    if length > rules.max_length {
        problems.push(Problem::new(
            "too-long",
            format!(
                "it is {length} characters long, and the limit is {}",
                rules.max_length
            ),
        ));
    }
}

fn example_type(rules: &Messages) -> &str {
    let feat = rules.types.iter().find(|kind| *kind == "feat");
    feat.or(rules.types.first()).map_or("feat", String::as_str)
}

fn closest_type(word: &str, rules: &Messages) -> Option<String> {
    let lower = word.to_lowercase();
    let alias = ALIASES
        .iter()
        .find(|(from, _)| *from == lower)
        .map(|(_, to)| *to);
    let known: Vec<_> = rules.types.iter().map(String::as_str).collect();
    alias
        .filter(|to| known.contains(to))
        .or_else(|| closest_in_any_case(word, &known))
        .map(str::to_owned)
}

/// A scope such as "api,ui" names several, and any guess would drop one.
fn closest_scope(scope: &str, rules: &Messages) -> Option<String> {
    let known: Vec<_> = rules.scopes.iter().map(String::as_str).collect();
    let single = !scope.contains([',', '/', ' ']);
    closest_in_any_case(scope, &known)
        .filter(|_| single)
        .map(str::to_owned)
}

fn closest_in_any_case<'a>(word: &str, known: &[&'a str]) -> Option<&'a str> {
    let word = word.to_lowercase();
    let find = |fits: fn(&str, &str) -> bool| {
        let mut found = known
            .iter()
            .filter(|known| fits(&known.to_lowercase(), &word));
        found.next().copied()
    };
    // Any other letter could make it another word: `cli` is not `ci`.
    find(|known, word| known == word).or_else(|| find(is_swapped))
}

/// Whether two neighbouring letters changed places, as in `fxi` for `fix`.
fn is_swapped(a: &str, b: &str) -> bool {
    let (a, b): (Vec<_>, Vec<_>) = (a.chars().collect(), b.chars().collect());
    let Some(at) = a.iter().zip(&b).position(|(a, b)| a != b) else {
        return false;
    };
    a.len() == b.len()
        && a.len() > at + 1
        && (a[at], a[at + 1]) == (b[at + 1], b[at])
        && a[at + 2..] == b[at + 2..]
}

/// Turns "Fixed the crash" into "fix: the crash" and "Add login" into "feat: add login". `None`
/// when a type is already there in some other form, such as "[feat] add login".
fn guess_type(text: &str, rules: &Messages) -> Option<String> {
    let text = text.trim();
    if Prefix::parse(text).is_some() {
        return Some(text.to_owned());
    }
    if mentions_type(text, rules) {
        return None;
    }
    let mut kind = example_type(rules);
    if let Some((first, rest)) = text.split_once(' ') {
        let word = first.to_lowercase();
        let known = |name: &str| rules.types.iter().find(|kind| kind.as_str() == name);
        let alias = ALIASES.iter().find(|(from, _)| *from == word);
        if let Some(found) = known(&word).or_else(|| alias.and_then(|(_, to)| known(to))) {
            // "fixed" says nothing that "fix: " does not already say. "Feature flags" does.
            if word == *found || ["fixes", "fixed", "refactoring"].contains(&word.as_str()) {
                return Some(format!("{found}: {}", rest.trim_start()));
            }
            kind = found;
        }
    }
    // With the rule on, the capital is reported and corrected like in any other description.
    let description = if starts_with_capital(text) && !rules.forbid_capital {
        lower_first(text)
    } else {
        text.to_owned()
    };
    Some(format!("{kind}: {description}"))
}

/// Whether a type stands on its own, or is followed by something like the usual colon.
fn mentions_type(text: &str, rules: &Messages) -> bool {
    let is_type = |word: &str| {
        rules
            .types
            .iter()
            .any(|kind| kind.eq_ignore_ascii_case(word))
    };
    if is_type(text) {
        return true;
    }
    let mut start = 0;
    for (at, c) in text.char_indices() {
        if c.is_alphanumeric() {
            continue;
        }
        let rest = text[at..].trim_start();
        let separator = rest.starts_with([':', '：', '(', ')', '[', ']', '|', '/', '–', '—'])
            || rest.starts_with("- ")
            || start == 0 && rest.starts_with(['!', ';']);
        if separator && is_type(&text[start..at]) {
            return true;
        }
        start = at + c.len_utf8();
    }
    false
}

/// Whether the first word starts with a capital, unless it is all capitals, such as "API".
fn starts_with_capital(text: &str) -> bool {
    let word: String = text.chars().take_while(|c| c.is_alphanumeric()).collect();
    let acronym = word.chars().count() > 1 && !word.chars().any(char::is_lowercase);
    word.starts_with(char::is_uppercase) && !acronym
}

/// Leaves names such as "GitHub" as they are.
fn lower_first(text: &str) -> String {
    let word = text.chars().take_while(|c| c.is_alphanumeric());
    if word.skip(1).any(char::is_uppercase) {
        return text.to_owned();
    }
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}
