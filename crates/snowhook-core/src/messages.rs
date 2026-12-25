//! Checks commit messages and PR titles against Conventional Commits and `[messages]`.

use crate::config::{Messages, closest};

/// One thing to fix. `rule` is a fixed name for programs, `message` is for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub rule: &'static str,
    pub message: String,
}

impl Problem {
    pub(crate) fn new(rule: &'static str, message: impl Into<String>) -> Self {
        Problem {
            rule,
            message: message.into(),
        }
    }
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
    let title = title.trim_end();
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
            Some(rest.to_owned())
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

/// Checks a commit message file. `comment` starts the lines that Git will remove.
pub fn check_commit(text: &str, rules: &Messages, comment: &str) -> Checked {
    let scissors = format!("{comment} ------------------------ >8 ------------------------");
    let mut lines = text
        .lines()
        .take_while(|line| line.trim_end() != scissors)
        .filter(|line| !line.starts_with(comment))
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
        known.iter().any(|start| rest.starts_with(start)) || rest.contains(" into ")
    })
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
        check_length(text, rules, &mut problems);
        let suggestion = guess_type(text, rules) + pr_number;
        return Checked {
            problems,
            suggestion: Some(suggestion),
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
            let known: Vec<_> = rules.scopes.iter().map(String::as_str).collect();
            fixed_scope = closest_in_any_case(scope, &known).map(|close| Some(close.to_owned()));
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
            description = description.trim_end_matches('.').to_owned();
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
        if let Some(inside) = rest.strip_prefix('(') {
            let (found, after) = inside.split_once(')')?;
            scope = Some(found);
            rest = skip_space(after);
        }
        let breaking = rest.starts_with('!');
        if breaking {
            rest = skip_space(&rest[1..]);
        }
        let description = rest.strip_prefix(':')?;
        Some(Prefix {
            kind,
            scope,
            breaking,
            misplaced_space: spaced,
            description,
        })
    }
}

/// Splits off the ` (#123)` that GitHub adds when it squashes a pull request.
fn split_pr_number(header: &str) -> (&str, &str) {
    let split = header.rfind(" (#").filter(|start| {
        header[start + 3..].strip_suffix(')').is_some_and(|number| {
            !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
        })
    });
    header.split_at(split.unwrap_or(header.len()))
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

fn closest_in_any_case<'a>(word: &str, known: &[&'a str]) -> Option<&'a str> {
    let same = known
        .iter()
        .find(|known| known.eq_ignore_ascii_case(word))
        .copied();
    same.or_else(|| closest(&word.to_lowercase(), known))
}

/// Turns "Fixed the crash" into "fix: the crash" and "Add login" into "feat: add login".
fn guess_type(text: &str, rules: &Messages) -> String {
    let text = text.trim();
    let mut kind = example_type(rules);
    if let Some((first, rest)) = text.split_once(' ') {
        let word = first.to_lowercase();
        let known = |name: &str| rules.types.iter().find(|kind| kind.as_str() == name);
        let alias = ALIASES.iter().find(|(from, _)| *from == word);
        if let Some(found) = known(&word).or_else(|| alias.and_then(|(_, to)| known(to))) {
            // "fixed" says nothing that "fix: " does not already say.
            if word.starts_with(found.as_str()) {
                return format!("{found}: {}", rest.trim_start());
            }
            kind = found;
        }
    }
    let description = if starts_with_capital(text) {
        lower_first(text)
    } else {
        text.to_owned()
    };
    format!("{kind}: {description}")
}

/// Whether the first word starts with a capital, unless it is all capitals, such as "API".
fn starts_with_capital(text: &str) -> bool {
    let word: String = text.chars().take_while(|c| c.is_alphanumeric()).collect();
    let acronym = word.chars().count() > 1 && !word.chars().any(char::is_lowercase);
    word.starts_with(char::is_uppercase) && !acronym
}

fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}
