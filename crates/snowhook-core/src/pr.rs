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
    /// Null when the account was deleted.
    pub user: Option<User>,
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
    let sections: Vec<_> = rules
        .required_sections
        .iter()
        .map(|name| simplify_markdown(name))
        .collect();
    let breaking_sections = ["breaking changes".to_owned(), "breaking change".to_owned()];
    let known_names: Vec<_> = sections.iter().chain(&breaking_sections).collect();
    let parse = |markdown: &str| {
        let mut document = Document::parse(markdown);
        document.place_lines(&known_names);
        document
    };
    let document = parse(body);
    let has_section = |name: &str| document.lines.iter().any(|line| line.section == name);
    // Each line of the templates with its section. An answer may be the same as the text of
    // another section, but not when that section's heading is gone and only its text is left.
    let unchanged: BTreeSet<(Option<String>, String)> = templates
        .iter()
        .flat_map(|template| parse(template).lines)
        .map(|line| {
            let key = line.key();
            let section = Some(line.section).filter(|name| !name.is_empty() && has_section(name));
            (section, key)
        })
        .collect();
    let is_unchanged = |line: &Line| {
        unchanged.contains(&(None, line.key()))
            || unchanged.contains(&(Some(line.section.clone()), line.key()))
    };
    let written = |line: &Line| line.has_content() && !is_unchanged(line);
    let mut problems = Vec::new();

    for (section, name) in rules.required_sections.iter().zip(&sections) {
        match document.section_has(std::slice::from_ref(name), &sections, written) {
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
            .filter(|line| !is_unchanged(line))
            .any(|line| closes_issue(&line.prose))
    {
        problems.push(Problem::new(
            "missing-issue",
            "it does not say which issue it closes. Add a line such as `Closes #123`",
        ));
    }
    for label in &rules.require_checked {
        let wanted = simplify_markdown(label);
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
        let section = document.section_has(&breaking_sections, &sections, written) == Some(true);
        let note = document.lines.iter().enumerate().any(|(index, line)| {
            let is_note = ["BREAKING CHANGE:", "BREAKING-CHANGE:"]
                .iter()
                .find(|start| line.prose.trim_start().starts_with(**start));
            // Code in front of the note is in `text`, but not in `prose`.
            let after = is_note.and_then(|start| Some(line.text.split_once(start)?.1));
            let Some(after) = after else { return false };
            // The explanation follows on the same line or below it.
            has_content(after) && written(line)
                || document.lines[index + 1..]
                    .iter()
                    .take_while(|line| line.heading.is_none())
                    .any(written)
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
    /// How many `<pre>` and `<code>` tags are open.
    code_tags: usize,
}

#[derive(Default)]
struct Line {
    /// The heading level, from 1 to 6.
    heading: Option<u8>,
    /// The heading is marked by a line of dashes below it.
    underlined: bool,
    /// The heading that this line is under, or its own text for a heading.
    section: String,
    text: String,
    /// The same text without code.
    prose: String,
    /// What a reader does not see as text, but what makes the line differ from the template:
    /// addresses of links and images, and the marks of checkboxes.
    details: String,
}

impl Line {
    fn has_content(&self) -> bool {
        self.heading.is_none() && has_content(&self.text)
    }

    /// Two lines with the same key say the same.
    fn key(&self) -> String {
        format!("{}\0{}", self.text.trim(), self.details)
    }
}

/// Letters, digits and emoji are content. Punctuation and invisible characters are not.
fn has_content(text: &str) -> bool {
    text.chars().any(|c| {
        // Symbols and emoji start at the arrows. Between them are the punctuation of Chinese and
        // Japanese, and characters that only change the one before.
        let symbol = c >= '\u{2190}'
            && !matches!(c, '\u{3000}'..='\u{303f}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ff00}'..='\u{ff0f}');
        c.is_alphanumeric() || symbol
    })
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
            code_tags: 0,
        };
        let mut html = String::new();
        let mut in_code = false;
        // Only the first line or lines of a list item are the label of its checkbox.
        let mut label: Option<(bool, String)> = None;
        for (event, range) in Parser::new_ext(&markdown, OPTIONS).into_offset_iter() {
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
                    let source = markdown[range].trim_end();
                    document.line().underlined = !source.starts_with('#') && source.ends_with('-');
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
                        .details
                        .push_str(if ticked { "[x]" } else { "[ ]" });
                    label = Some((ticked, String::new()));
                }
                Event::Start(Tag::Image { dest_url, .. }) => {
                    if !dest_url.is_empty() {
                        document.line().text.push_str("image ");
                    }
                    document.line().details.push_str(&dest_url);
                }
                Event::Start(Tag::Link { dest_url, .. }) => {
                    document.line().details.push_str(&dest_url);
                }
                Event::InlineHtml(part) => {
                    html.push_str(&part);
                    if html.ends_with('>') {
                        document.push_html(&std::mem::take(&mut html));
                    }
                }
                // HTML arrives line by line, but one tag can cover several lines.
                Event::Html(part) => html.push_str(&part),
                Event::End(TagEnd::HtmlBlock) => {
                    document.push_html(&std::mem::take(&mut html));
                    document.code_tags = 0;
                    document.new_line();
                }
                Event::End(TagEnd::TableCell) => document.push(" | "),
                Event::SoftBreak | Event::HardBreak | Event::Start(Tag::Item) => {
                    document.new_line()
                }
                Event::End(TagEnd::Paragraph) => {
                    document.code_tags = 0;
                    document.new_line();
                }
                Event::End(
                    TagEnd::Heading(_) | TagEnd::Item | TagEnd::TableHead | TagEnd::TableRow,
                ) => document.new_line(),
                _ => {}
            }
        }
        document
    }

    /// Notes the section of each line. `names` are the headings that the rules look for.
    fn place_lines(&mut self, names: &[&String]) {
        let mut section = String::new();
        for line in &mut self.lines {
            let name = simplify(&line.text);
            // Text right above a line of dashes is a heading in Markdown, but rarely meant as one.
            if line.underlined && !names.contains(&&name) {
                line.heading = None;
            }
            if line.heading.is_some() {
                section = name;
            }
            line.section.clone_from(&section);
        }
    }

    fn line(&mut self) -> &mut Line {
        self.lines.last_mut().expect("there is always a line")
    }

    fn new_line(&mut self) {
        self.lines.push(Line::default());
    }

    fn push(&mut self, text: &str) {
        let in_code = self.code_tags > 0;
        let line = self.line();
        line.text.push_str(text);
        if !in_code {
            line.prose.push_str(text);
        }
    }

    /// Adds the text around the tags, and counts pictures and videos as content.
    fn push_html(&mut self, html: &str) {
        let mut rest = html;
        while let Some(start) = rest.find('<') {
            self.push_html_text(&rest[..start]);
            let (tag, after) = match rest[start..].find('>') {
                Some(end) => rest[start..].split_at(end + 1),
                None => (&rest[start..], ""),
            };
            rest = after;
            let closes = tag.starts_with("</");
            let name: String = tag
                .trim_start_matches(['<', '/'])
                .chars()
                .take_while(char::is_ascii_alphanumeric)
                .collect::<String>()
                .to_lowercase();
            let address = tag.split_once("src=").or_else(|| tag.split_once("href="));
            let address = address.map(|(_, value)| value.trim_start_matches(['"', '\'']));
            let has_address = address
                .is_some_and(|value| !value.is_empty() && !value.starts_with(['>', ' ', '/']));
            if has_address {
                self.line().details.push_str(tag);
            }
            match name.as_str() {
                "img" | "video" | "source" if has_address => self.line().text.push_str("image "),
                "pre" | "code" if closes => self.code_tags = self.code_tags.saturating_sub(1),
                "pre" | "code" => self.code_tags += 1,
                _ => {}
            }
        }
        self.push_html_text(rest);
    }

    fn push_html_text(&mut self, text: &str) {
        for (index, line) in text.replace("&nbsp;", " ").split('\n').enumerate() {
            if index > 0 {
                self.new_line();
            }
            self.push(line);
        }
    }

    /// Whether any section with one of these names has a line that counts. `None` when there is
    /// no such section. A section runs until the next heading of the same or a higher level, or
    /// until another of the `sections` starts.
    fn section_has(
        &self,
        names: &[String],
        sections: &[String],
        counts: impl Fn(&Line) -> bool,
    ) -> Option<bool> {
        let mut found = None;
        for (index, line) in self.lines.iter().enumerate() {
            let Some(level) = line.heading else { continue };
            if !names.contains(&simplify(&line.text)) {
                continue;
            }
            let ends = |line: &Line| {
                line.heading
                    .is_some_and(|other| other <= level || sections.contains(&simplify(&line.text)))
            };
            let mut inside = self.lines[index + 1..]
                .iter()
                .take_while(|line| !ends(line));
            found = Some(inside.any(&counts) || found == Some(true));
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

/// The text of a heading or checkbox label from the config, which may be Markdown.
fn simplify_markdown(markdown: &str) -> String {
    let rendered = Document::parse(&format!("# {}", markdown.trim()));
    simplify(
        &rendered
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<String>(),
    )
}

/// Makes two labels or headings comparable: no case, repeated spaces, or emoji and punctuation
/// around them.
fn simplify(text: &str) -> String {
    let words = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let trimmed = words.trim_matches(|c: char| !c.is_alphanumeric());
    if trimmed.is_empty() {
        words
    } else {
        trimmed.to_owned()
    }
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
    // "#12,#13" names two issues.
    let word = word.split([',', ';']).next().unwrap_or_default();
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
