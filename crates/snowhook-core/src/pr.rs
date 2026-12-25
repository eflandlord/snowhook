//! Checks the body of a pull request.

use std::collections::BTreeSet;
use std::fs;
use std::ops::Range;
use std::path::Path;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use serde::Deserialize;

use crate::config::PrBody;
use crate::error::{Error, Result};
use crate::messages::Problem;

/// The parts of a pull request that Snowhook checks, from a GitHub event file.
#[derive(Debug, Deserialize)]
pub struct PullRequest {
    pub title: String,
    /// GitHub sends null for an empty body.
    pub body: Option<String>,
    pub user: User,
}

#[derive(Debug, Deserialize)]
pub struct User {
    pub login: String,
}

impl PullRequest {
    pub fn from_event(json: &str) -> Result<Self> {
        #[derive(Deserialize)]
        struct GithubEvent {
            pull_request: Option<PullRequest>,
        }
        let event: GithubEvent = serde_json::from_str(json)
            .map_err(|error| Error::new(format!("cannot understand the GitHub event: {error}")))?;
        event.pull_request.ok_or_else(|| {
            Error::new("the GitHub event has no pull_request. Run this in a workflow that is triggered by `pull_request`")
        })
    }
}

/// Reads every PR template in the places GitHub looks.
pub fn load_templates(root: &Path) -> Vec<String> {
    let is_template = |path: &Path| {
        let name = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        let extension = path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        (
            name == "pull_request_template",
            matches!(extension.as_str(), "md" | "txt" | ""),
        )
    };
    let entries = |folder: &Path| -> Vec<_> {
        fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .collect()
    };
    let mut templates = Vec::new();
    for folder in ["", ".github", "docs"] {
        for path in entries(&root.join(folder)) {
            let (named, readable) = is_template(&path);
            if !named {
                continue;
            }
            let files = if path.is_dir() {
                entries(&path)
            } else if readable {
                vec![path]
            } else {
                continue;
            };
            let texts = files.iter().filter_map(|file| fs::read(file).ok());
            templates.extend(texts.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()));
        }
    }
    templates
}

/// Checks the body. `breaking` says whether the title marks a breaking change.
pub fn check_body(
    body: &str,
    rules: &PrBody,
    templates: &[String],
    breaking: bool,
) -> Vec<Problem> {
    let document = Document::parse(body);
    let mut unchanged = BTreeSet::new();
    for template in templates {
        for line in Document::parse(template).lines {
            unchanged.insert(line.text.trim().to_owned());
        }
    }
    let written = |line: &&Line| line.has_content() && !unchanged.contains(line.text.trim());
    let mut problems = Vec::new();

    for section in &rules.required_sections {
        match document.section_has(&[section], written) {
            Some(true) => {}
            Some(false) => problems.push(Problem::new(
                "empty-section",
                format!("the section `{section}` has nothing in it yet. Text from the PR template does not count"),
            )),
            None => problems.push(Problem::new(
                "missing-section",
                format!("there is no section called `{section}`. Add the heading `## {section}` with some text below it"),
            )),
        }
    }
    if rules.require_issue
        && !document
            .lines
            .iter()
            .filter(|line| !unchanged.contains(line.text.trim()))
            .any(|line| closes_issue(&line.prose))
    {
        problems.push(Problem::new(
            "missing-issue",
            "it does not say which issue it closes. Add a line such as `Closes #123`",
        ));
    }
    for label in &rules.require_checked {
        let wanted = simplify(label);
        let mut found = document
            .checkboxes
            .iter()
            .filter(|(_, text)| simplify(text) == wanted)
            .peekable();
        if found.peek().is_none() {
            problems.push(Problem::new(
                "missing-checkbox",
                format!("the checkbox `{label}` is missing. Add the line `- [x] {label}` once it is done"),
            ));
        } else if !found.any(|(ticked, _)| *ticked) {
            problems.push(Problem::new(
                "unticked-checkbox",
                format!("the checkbox `{label}` is not ticked"),
            ));
        }
    }
    if rules.require_breaking_details && breaking {
        let section =
            document.section_has(&["Breaking changes", "Breaking change"], written) == Some(true);
        let note = document.lines.iter().any(|line| {
            let text = line.prose.trim();
            let note = text
                .strip_prefix("BREAKING CHANGE:")
                .or_else(|| text.strip_prefix("BREAKING-CHANGE:"));
            note.is_some_and(|note| !note.trim().is_empty())
                && !unchanged.contains(line.text.trim())
        });
        if !section && !note {
            problems.push(Problem::new(
                "missing-breaking-details",
                "the title marks a breaking change with `!`, but nothing explains it. Add a `## Breaking changes` section, or a line that starts with `BREAKING CHANGE: `",
            ));
        }
    }
    problems
}

/// What a reader sees of some Markdown, line by line, without HTML comments.
struct Document {
    lines: Vec<Line>,
    /// Whether each checkbox is ticked, and its label.
    checkboxes: Vec<(bool, String)>,
}

#[derive(Default)]
struct Line {
    /// The heading level, from 1 to 6.
    heading: Option<u8>,
    text: String,
    /// The same text without code.
    prose: String,
}

impl Line {
    fn has_content(&self) -> bool {
        // Letters, digits and emoji are content. Leftover dashes and brackets are not.
        self.heading.is_none()
            && self
                .text
                .chars()
                .any(|c| c.is_alphanumeric() || !c.is_ascii() && !c.is_whitespace())
    }
}

const OPTIONS: Options = Options::ENABLE_TASKLISTS
    .union(Options::ENABLE_TABLES)
    .union(Options::ENABLE_STRIKETHROUGH);

impl Document {
    fn parse(markdown: &str) -> Self {
        let markdown = remove_comments(&markdown.replace("\r\n", "\n"));
        let mut document = Document {
            lines: vec![Line::default()],
            checkboxes: Vec::new(),
        };
        let mut in_code = false;
        // Only the first line or lines of a list item are the label of its checkbox.
        let mut label: Option<(bool, String)> = None;
        for event in Parser::new_ext(&markdown, OPTIONS) {
            if let Some((_, text)) = &mut label {
                match &event {
                    Event::Text(part) | Event::Code(part) => text.push_str(part),
                    Event::SoftBreak | Event::HardBreak => text.push(' '),
                    Event::Start(Tag::List(_) | Tag::Paragraph)
                    | Event::End(TagEnd::Item | TagEnd::Paragraph) => {
                        document.checkboxes.extend(label.take());
                    }
                    _ => {}
                }
            }
            match event {
                Event::Start(Tag::Heading { level, .. }) => {
                    document.new_line();
                    document.line().heading = Some(level as u8);
                }
                Event::Start(Tag::CodeBlock(_)) => {
                    document.new_line();
                    in_code = true;
                }
                Event::End(TagEnd::CodeBlock) => {
                    in_code = false;
                    document.new_line();
                }
                Event::Text(text) if in_code => {
                    for line in text.lines() {
                        document.line().text.push_str(line);
                        document.new_line();
                    }
                }
                Event::Text(text) => document.push(&text),
                Event::Code(text) => document.line().text.push_str(&text),
                Event::TaskListMarker(ticked) => {
                    document
                        .line()
                        .text
                        .push_str(if ticked { "[x] " } else { "[ ] " });
                    label = Some((ticked, String::new()));
                }
                Event::Start(Tag::Image { .. }) => document.line().text.push_str("image "),
                Event::Html(html) | Event::InlineHtml(html) => document.push_html(&html),
                Event::End(TagEnd::TableCell) => document.push(" | "),
                Event::SoftBreak | Event::HardBreak | Event::Start(Tag::Item) => {
                    document.new_line()
                }
                Event::End(
                    TagEnd::Paragraph
                    | TagEnd::Heading(_)
                    | TagEnd::Item
                    | TagEnd::HtmlBlock
                    | TagEnd::TableHead
                    | TagEnd::TableRow,
                ) => document.new_line(),
                _ => {}
            }
        }
        document
    }

    fn line(&mut self) -> &mut Line {
        self.lines.last_mut().expect("there is always a line")
    }

    fn new_line(&mut self) {
        self.lines.push(Line::default());
    }

    fn push(&mut self, text: &str) {
        let line = self.line();
        line.text.push_str(text);
        line.prose.push_str(text);
    }

    /// Adds the text around the tags, and counts pictures and videos as content.
    fn push_html(&mut self, html: &str) {
        let mut rest = html;
        while let Some(start) = rest.find('<') {
            self.push(&rest[..start]);
            let tag = &rest[start..];
            let name: String = tag[1..]
                .chars()
                .take_while(char::is_ascii_alphanumeric)
                .collect();
            if matches!(name.to_lowercase().as_str(), "img" | "video" | "picture") {
                self.line().text.push_str("image ");
            }
            rest = tag.find('>').map_or("", |end| &tag[end + 1..]);
        }
        self.push(rest);
    }

    /// Whether any section with one of these names has a line that counts. `None` when there is
    /// no such section. A section runs until the next heading of the same or a higher level.
    fn section_has(&self, names: &[&str], counts: impl Fn(&&Line) -> bool) -> Option<bool> {
        let names: Vec<_> = names.iter().map(|name| simplify(name)).collect();
        let mut found = None;
        for (index, line) in self.lines.iter().enumerate() {
            let Some(level) = line.heading else { continue };
            if !names.contains(&simplify(line.text.trim().trim_end_matches(':'))) {
                continue;
            }
            let inside = self.lines[index + 1..]
                .iter()
                .take_while(|line| line.heading.is_none_or(|other| other > level));
            found = Some(found == Some(true) || inside.filter(|line| counts(line)).count() > 0);
        }
        found
    }
}

/// Removes HTML comments, but not text that only looks like one inside code.
fn remove_comments(markdown: &str) -> String {
    let mut comments: Vec<Range<usize>> = Vec::new();
    for (event, range) in Parser::new_ext(markdown, OPTIONS).into_offset_iter() {
        if !matches!(event, Event::Html(_) | Event::InlineHtml(_)) {
            continue;
        }
        let mut from = range
            .start
            .max(comments.last().map_or(0, |comment| comment.end));
        while from < range.end {
            let Some(start) = markdown[from..range.end].find("<!--").map(|at| from + at) else {
                break;
            };
            // A comment that is never closed hides the rest of the text.
            let end = markdown[start + 4..]
                .find("-->")
                .map_or(markdown.len(), |at| start + 4 + at + 3);
            comments.push(start..end);
            from = end;
        }
    }
    let mut kept = String::with_capacity(markdown.len());
    let mut from = 0;
    for comment in comments {
        kept.push_str(&markdown[from..comment.start]);
        from = comment.end;
    }
    kept.push_str(&markdown[from..]);
    kept
}

/// Makes two labels or headings comparable: no case, formatting or repeated spaces.
fn simplify(text: &str) -> String {
    let plain: String = text.chars().filter(|c| !matches!(c, '`' | '*')).collect();
    plain
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Whether the text links an issue with one of GitHub's closing keywords.
fn closes_issue(text: &str) -> bool {
    const KEYWORDS: [&str; 9] = [
        "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved",
    ];
    let words: Vec<_> = text.split_whitespace().collect();
    words.windows(2).any(|pair| {
        let keyword = pair[0].trim_start_matches(|c: char| !c.is_alphanumeric());
        let keyword = keyword.strip_suffix(':').unwrap_or(keyword).to_lowercase();
        KEYWORDS.contains(&keyword.as_str()) && is_issue(pair[1])
    })
}

/// `#12`, `owner/repo#12` or `https://github.com/owner/repo/issues/12`, with punctuation after it.
fn is_issue(word: &str) -> bool {
    let word = word.trim_end_matches(|c: char| !c.is_alphanumeric());
    let is_number = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let is_name = |text: &str| {
        !text.is_empty()
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if let Some(url) = word
        .strip_prefix("https://")
        .or_else(|| word.strip_prefix("http://"))
    {
        let parts: Vec<_> = url.split('/').collect();
        return matches!(parts[..], [_, owner, repo, "issues", number]
            if is_name(owner) && is_name(repo) && is_number(number.split('#').next().unwrap_or("")));
    }
    let Some((repo, number)) = word.split_once('#') else {
        return false;
    };
    let repo_fits = repo.is_empty()
        || repo
            .split_once('/')
            .is_some_and(|(owner, name)| is_name(owner) && is_name(name));
    repo_fits && is_number(number)
}
