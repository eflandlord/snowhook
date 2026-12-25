//! The `snowhook pr` command.

use std::io::Read;
use std::path::PathBuf;

use anstream::println;
use clap::ValueEnum;
use serde_json::{Value, json};
use snowhook_core::git::Repo;
use snowhook_core::messages::{Problem, check_title};
use snowhook_core::pr::{PullRequest, check_body, load_templates};
use snowhook_core::{Error, Result};

use crate::{decode, github, read_text};

#[derive(clap::Args)]
#[command(group = clap::ArgGroup::new("source").required(true).multiple(true))]
pub struct Args {
    /// The title to check
    #[arg(long, group = "source", allow_hyphen_values = true)]
    title: Option<String>,
    /// A file with the body to check, or - to read it from stdin
    #[arg(long, value_name = "FILE", group = "source")]
    body_file: Option<PathBuf>,
    /// Read the title, body and author from the file in GITHUB_EVENT_PATH
    #[arg(long, group = "source", conflicts_with_all = ["title", "body_file"])]
    github_event: bool,
    #[arg(long, value_enum, default_value_t = Format::Text)]
    format: Format,
}

impl Args {
    pub fn for_github(&self) -> bool {
        self.format == Format::Github
    }
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Format {
    Text,
    Json,
    /// Annotations and a job summary, for GitHub Actions
    Github,
}

/// The result for the title or the body.
pub enum Part {
    Skipped(String),
    Checked {
        problems: Vec<Problem>,
        suggestion: Option<String>,
    },
}

impl Part {
    fn passed(&self) -> bool {
        match self {
            Part::Skipped(_) => true,
            Part::Checked { problems, .. } => problems.is_empty(),
        }
    }

    fn print(&self, name: &str) {
        match self {
            Part::Skipped(reason) => println!("{name}: not checked, because {reason}"),
            Part::Checked { problems, .. } if problems.is_empty() => println!("{name}: ok"),
            Part::Checked {
                problems,
                suggestion,
            } => {
                println!("{name}: needs a change");
                for problem in problems {
                    println!("  - {}", problem.message);
                }
                if let Some(suggestion) = suggestion {
                    println!("  Try this instead:\n    {suggestion}");
                }
            }
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Part::Skipped(reason) => {
                json!({ "status": "skipped", "reason": reason, "problems": [], "suggestion": null })
            }
            Part::Checked {
                problems,
                suggestion,
            } => json!({
                "status": if problems.is_empty() { "passed" } else { "failed" },
                "problems": problems
                    .iter()
                    .map(|problem| json!({ "rule": problem.rule, "message": problem.message }))
                    .collect::<Vec<_>>(),
                "suggestion": suggestion,
            }),
        }
    }
}

struct Input {
    title: Option<String>,
    body: Option<String>,
    author: Option<String>,
}

pub fn run(args: &Args) -> Result<bool> {
    let input = read_input(args)?;
    let repo = Repo::discover(&crate::current_dir()?)?;
    let config = crate::load_config(repo.as_ref())?.unwrap_or_default();
    let messages = config.messages.unwrap_or_default();
    let rules = config.pr.body;

    let title = input
        .title
        .as_deref()
        .map(|title| check_title(title, &messages));
    let breaking = title.as_ref().is_some_and(|title| title.breaking);
    let title = title.map(|title| Part::Checked {
        problems: title.problems,
        suggestion: title.suggestion,
    });
    let ignored = input.author.filter(|author| {
        rules
            .ignore_authors
            .iter()
            .any(|ignored| ignored.eq_ignore_ascii_case(author))
    });
    let body = match (&input.body, ignored) {
        (None, _) => None,
        (Some(_), _) if !rules.enabled => Some(Part::Skipped(
            "[pr.body] is not enabled in snowhook.toml".into(),
        )),
        (Some(_), Some(author)) => Some(Part::Skipped(format!("{author} is in ignore_authors"))),
        (Some(body), None) => {
            let root = repo.map_or_else(crate::current_dir, |repo| Ok(repo.root))?;
            let problems = check_body(body, &rules, &load_templates(&root), breaking);
            Some(Part::Checked {
                problems,
                suggestion: None,
            })
        }
    };

    let passed = title.iter().chain(&body).all(Part::passed);
    match args.format {
        Format::Text => given([("title", &title), ("body", &body)])
            .iter()
            .for_each(|(name, part)| part.print(name)),
        Format::Github => {
            let parts = [("Pull request title", &title), ("Pull request body", &body)];
            github::report(&given(parts))?;
        }
        Format::Json => {
            let result = json!({
                "passed": passed,
                "title": title.as_ref().map(Part::to_json),
                "body": body.as_ref().map(Part::to_json),
            });
            println!("{result:#}");
        }
    }
    Ok(passed)
}

fn given<'a>(parts: [(&'static str, &'a Option<Part>); 2]) -> Vec<(&'static str, &'a Part)> {
    parts
        .into_iter()
        .filter_map(|(name, part)| Some((name, part.as_ref()?)))
        .collect()
}

fn read_input(args: &Args) -> Result<Input> {
    if args.github_event {
        let path = std::env::var_os("GITHUB_EVENT_PATH").ok_or_else(|| {
            Error::new(
                "GITHUB_EVENT_PATH is not set. `--github-event` only works in GitHub Actions",
            )
        })?;
        let event = PullRequest::from_event(&read_text(&PathBuf::from(path))?)?;
        return Ok(Input {
            title: Some(event.title),
            body: Some(event.body.unwrap_or_default()),
            author: event.user.map(|user| user.login),
        });
    }
    let body = match &args.body_file {
        Some(path) if path.as_os_str() == "-" => {
            let mut bytes = Vec::new();
            std::io::stdin()
                .read_to_end(&mut bytes)
                .map_err(|error| Error::new(format!("cannot read the body from stdin: {error}")))?;
            Some(decode(&bytes))
        }
        Some(path) => Some(read_text(path)?),
        None => None,
    };
    Ok(Input {
        title: args.title.clone(),
        body,
        author: None,
    })
}
