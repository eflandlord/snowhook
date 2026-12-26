//! Reads and checks `snowhook.toml`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::Range;
use std::path::{Component, Path};

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde::Deserialize;
use serde::de::{self, Deserializer, SeqAccess, Visitor};
use toml::Spanned;

use crate::error::{Error, Result};

pub const FILE_NAME: &str = "snowhook.toml";
const STAGED_FILES: &str = "{staged_files}";
const HOOK_ARGS: &str = "{hook_args}";

macro_rules! hook_names {
    ($($variant:ident => $name:literal,)*) => {
        /// A hook that Git runs in a working copy.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        pub enum HookName { $($variant,)* }

        impl HookName {
            pub const ALL: &[HookName] = &[$(HookName::$variant,)*];
            pub const NAMES: &[&str] = &[$($name,)*];

            pub fn as_str(self) -> &'static str {
                match self { $(HookName::$variant => $name,)* }
            }

            pub fn from_name(name: &str) -> Option<Self> {
                match name { $($name => Some(HookName::$variant),)* _ => None }
            }
        }
    };
}

hook_names! {
    ApplypatchMsg => "applypatch-msg",
    PreApplypatch => "pre-applypatch",
    PostApplypatch => "post-applypatch",
    PreCommit => "pre-commit",
    PreMergeCommit => "pre-merge-commit",
    PrepareCommitMsg => "prepare-commit-msg",
    CommitMsg => "commit-msg",
    PostCommit => "post-commit",
    PreRebase => "pre-rebase",
    PostCheckout => "post-checkout",
    PostMerge => "post-merge",
    PrePush => "pre-push",
    PreAutoGc => "pre-auto-gc",
    PostRewrite => "post-rewrite",
    SendemailValidate => "sendemail-validate",
}

impl fmt::Display for HookName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for HookName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        HookName::from_name(&name).ok_or_else(|| de::Error::unknown_variant(&name, HookName::NAMES))
    }
}

#[derive(Debug, Default)]
pub struct Config {
    pub hooks: BTreeMap<HookName, Hook>,
    /// `None` when the file has no `[messages]` table, which also means no `commit-msg` check.
    pub messages: Option<Messages>,
    pub pr: Pr,
}

#[derive(Debug)]
pub struct Hook {
    pub parallel: bool,
    pub commands: Vec<Command>,
}

#[derive(Debug)]
pub struct Command {
    pub name: String,
    pub run: Script,
    pub files: FileFilter,
    /// Relative to the repository root, with `/` between folders.
    pub cwd: Option<String>,
    pub env: BTreeMap<String, String>,
    /// Whether a pre-commit command may change what is staged.
    pub stages_files: bool,
}

/// What a command runs, with its placeholders found.
#[derive(Debug)]
pub enum Script {
    Direct(Vec<Word>),
    Shell(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Word {
    Literal(String),
    StagedFiles,
    HookArgs,
}

impl Script {
    pub fn uses_staged_files(&self) -> bool {
        match self {
            Script::Direct(words) => words.contains(&Word::StagedFiles),
            Script::Shell(line) => line.contains(STAGED_FILES),
        }
    }

    /// What it says, without the placeholders of a direct command.
    pub(crate) fn text(&self) -> String {
        let words = match self {
            Script::Shell(line) => return line.clone(),
            Script::Direct(words) => words,
        };
        let literals = words.iter().filter_map(|word| match word {
            Word::Literal(text) => Some(text.as_str()),
            _ => None,
        });
        literals.collect::<Vec<_>>().join(" ")
    }

    /// The shell line, with files as `"$@"` and each of Git's hook arguments as a variable.
    /// A shell never reads the value of a variable as code, wherever it stands.
    pub(crate) fn shell_line(line: &str, hook_args: usize) -> String {
        let variables: Vec<_> = (1..=hook_args)
            .map(|number| format!("\"${{{}}}\"", hook_arg_variable(number)))
            .collect();
        line.replace(STAGED_FILES, "\"$@\"")
            .replace(HOOK_ARGS, &variables.join(" "))
    }
}

/// The variable that holds one of Git's hook arguments for a shell line, counted from 1.
pub(crate) fn hook_arg_variable(number: usize) -> String {
    format!("SNOWHOOK_ARG_{number}")
}

/// Decides which files a command cares about.
#[derive(Debug)]
pub struct FileFilter {
    glob: Option<GlobSet>,
    exclude: GlobSet,
}

impl FileFilter {
    pub fn matches(&self, path: impl AsRef<Path>) -> bool {
        let path = path.as_ref();
        self.glob.as_ref().is_none_or(|glob| glob.is_match(path)) && !self.exclude.is_match(path)
    }

    pub fn has_glob(&self) -> bool {
        self.glob.is_some() || !self.exclude.is_empty()
    }
}

/// Rules shared by commit messages and PR titles.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Messages {
    #[serde(deserialize_with = "message_types")]
    pub types: Vec<String>,
    /// Empty means any scope.
    pub scopes: Vec<String>,
    pub require_scope: bool,
    #[serde(deserialize_with = "max_length")]
    pub max_length: usize,
    pub forbid_capital: bool,
    pub forbid_full_stop: bool,
}

impl Default for Messages {
    fn default() -> Self {
        let types = [
            "feat", "fix", "docs", "refactor", "perf", "test", "build", "ci", "chore", "revert",
        ];
        Messages {
            types: types.map(String::from).to_vec(),
            scopes: Vec::new(),
            require_scope: false,
            max_length: 72,
            forbid_capital: false,
            forbid_full_stop: false,
        }
    }
}

fn message_types<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Vec<String>, D::Error> {
    let types = Vec::<String>::deserialize(deserializer)?;
    let fits = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_');
    if types.is_empty() {
        return Err(de::Error::custom("`types` needs at least one type"));
    }
    match types
        .iter()
        .find(|kind| kind.is_empty() || !kind.chars().all(fits))
    {
        Some(kind) => Err(de::Error::custom(format!(
            "`{kind}` cannot be a type. Use letters, digits, `-` and `_`"
        ))),
        None => Ok(types),
    }
}

fn max_length<'de, D: Deserializer<'de>>(deserializer: D) -> std::result::Result<usize, D::Error> {
    match usize::deserialize(deserializer)? {
        0 => Err(de::Error::custom("`max_length` must be at least 1")),
        length => Ok(length),
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Pr {
    pub body: PrBody,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PrBody {
    pub enabled: bool,
    pub required_sections: Vec<String>,
    pub require_issue: bool,
    pub require_checked: Vec<String>,
    pub require_breaking_details: bool,
    pub ignore_authors: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    hooks: BTreeMap<HookName, RawHook>,
    messages: Option<Messages>,
    #[serde(default)]
    pr: Pr,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawHook {
    #[serde(default)]
    parallel: bool,
    #[serde(default)]
    commands: Vec<RawCommand>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCommand {
    name: Spanned<String>,
    run: Spanned<String>,
    glob: Option<Spanned<Globs>>,
    exclude: Option<Spanned<Globs>>,
    cwd: Option<Spanned<String>>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    shell: bool,
    stages_files: Option<Spanned<bool>>,
}

/// One glob or a list of them.
struct Globs(Vec<String>);

impl<'de> Deserialize<'de> for Globs {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct GlobsVisitor;

        impl<'de> Visitor<'de> for GlobsVisitor {
            type Value = Globs;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a glob or a list of globs")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> std::result::Result<Globs, E> {
                Ok(Globs(vec![value.to_owned()]))
            }

            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> std::result::Result<Globs, A::Error> {
                let mut globs = Vec::new();
                while let Some(glob) = seq.next_element()? {
                    globs.push(glob);
                }
                Ok(Globs(globs))
            }
        }

        deserializer.deserialize_any(GlobsVisitor)
    }
}

impl Config {
    /// Reads `snowhook.toml` in `root`. `None` when there is no such file.
    pub fn load(root: &Path) -> Result<Option<Self>> {
        let path = root.join(FILE_NAME);
        match std::fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text, FILE_NAME).map(Some),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Error::new(format!(
                "cannot read {}: {error}",
                path.display()
            ))),
        }
    }

    /// `label` is the file name shown in error messages.
    pub fn parse(text: &str, label: &str) -> Result<Self> {
        let source = Source { text, label };
        let raw: RawConfig = toml::from_str(text).map_err(|error| {
            source.error(error.span().unwrap_or(0..0), &explain(error.message()))
        })?;
        let mut hooks = BTreeMap::new();
        for (name, hook) in raw.hooks {
            let mut seen = BTreeSet::new();
            for command in &hook.commands {
                if !seen.insert(command.name.get_ref().clone()) {
                    let message =
                        format!("{name} has two commands named `{}`", command.name.get_ref());
                    return Err(source.error(command.name.span(), &message));
                }
                if let Some(stages) = &command.stages_files
                    && name != HookName::PreCommit
                {
                    let message = "`stages_files` only works for pre-commit commands";
                    return Err(source.error(stages.span(), message));
                }
            }
            let commands = hook
                .commands
                .into_iter()
                .map(|command| source.command(command))
                .collect::<Result<_>>()?;
            hooks.insert(
                name,
                Hook {
                    parallel: hook.parallel,
                    commands,
                },
            );
        }
        Ok(Config {
            hooks,
            messages: raw.messages,
            pr: raw.pr,
        })
    }
}

/// The text being read, for errors that point at a line.
struct Source<'a> {
    text: &'a str,
    label: &'a str,
}

impl Source<'_> {
    fn error(&self, span: Range<usize>, message: &str) -> Error {
        let before = &self.text[..span.start.min(self.text.len())];
        let line = before.matches('\n').count() + 1;
        let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
        Error::new(format!("{}:{line}:{column}: {message}", self.label))
    }

    fn command(&self, raw: RawCommand) -> Result<Command> {
        if raw.name.get_ref().trim().is_empty() {
            return Err(self.error(raw.name.span(), "`name` is empty"));
        }
        let run = parse_script(raw.run.get_ref(), raw.shell)
            .map_err(|message| self.error(raw.run.span(), &message))?;
        if let Some(globs) = raw
            .glob
            .as_ref()
            .filter(|globs| globs.get_ref().0.is_empty())
        {
            let message = "`glob` has no pattern, so the command would never run";
            return Err(self.error(globs.span(), message));
        }
        let glob = raw.glob.map(|globs| self.glob_set(&globs)).transpose()?;
        let exclude = match raw.exclude {
            Some(globs) => self.glob_set(&globs)?,
            None => GlobSet::empty(),
        };
        let cwd = raw.cwd.map(|cwd| self.cwd(&cwd)).transpose()?;
        Ok(Command {
            name: raw.name.into_inner(),
            run,
            files: FileFilter { glob, exclude },
            cwd,
            env: raw.env,
            stages_files: raw.stages_files.is_some_and(Spanned::into_inner),
        })
    }

    fn glob_set(&self, globs: &Spanned<Globs>) -> Result<GlobSet> {
        let mut set = GlobSetBuilder::new();
        for glob in &globs.get_ref().0 {
            // These are fine as globs, but no file name has this form.
            if glob.trim().is_empty() {
                return Err(self.error(globs.span(), "one of these patterns is empty"));
            }
            if let Some(start) = ["./", "/"].iter().find(|start| glob.starts_with(**start)) {
                let message = format!(
                    "the pattern `{glob}` must not start with `{start}`. It is already relative to the root, or to `cwd`"
                );
                return Err(self.error(globs.span(), &message));
            }
            let parsed = GlobBuilder::new(glob)
                .literal_separator(true)
                .build()
                .map_err(|error| {
                    self.error(
                        globs.span(),
                        &format!("glob `{glob}` is not valid: {}", error.kind()),
                    )
                })?;
            set.add(parsed);
        }
        set.build()
            .map_err(|error| self.error(globs.span(), &error.to_string()))
    }

    fn cwd(&self, cwd: &Spanned<String>) -> Result<String> {
        let mut folders = Vec::new();
        for component in Path::new(cwd.get_ref()).components() {
            match component {
                Component::CurDir => {}
                Component::Normal(folder) => folders.push(folder.to_string_lossy()),
                _ => return Err(self.error(cwd.span(), "`cwd` must stay inside the repository")),
            }
        }
        // Windows does not treat a leading slash as an absolute path, so check it by hand.
        if cwd.get_ref().starts_with('/') {
            return Err(self.error(cwd.span(), "`cwd` must stay inside the repository"));
        }
        Ok(folders.join("/"))
    }
}

fn parse_script(run: &str, shell: bool) -> std::result::Result<Script, String> {
    if run.trim().is_empty() {
        return Err("`run` is empty".into());
    }
    if let Some(typo) = placeholder_typo(run) {
        return Err(typo);
    }
    if shell {
        for placeholder in [STAGED_FILES, HOOK_ARGS] {
            let alone = |c: char| c.is_whitespace() || ";&|()<>".contains(c);
            for (start, _) in run.match_indices(placeholder) {
                let before = &run[..start];
                let after = run[start + placeholder.len()..].chars().next();
                if ends_inside_quotes(before)
                    || !before.chars().next_back().is_none_or(alone)
                    || !after.is_none_or(alone)
                {
                    return Err(not_alone(placeholder));
                }
            }
        }
        return Ok(Script::Shell(run.to_owned()));
    }
    let words = shlex::split(run).ok_or("`run` has an unclosed quote")?;
    words
        .into_iter()
        .map(|word| match word.as_str() {
            STAGED_FILES => Ok(Word::StagedFiles),
            HOOK_ARGS => Ok(Word::HookArgs),
            _ if word.contains(STAGED_FILES) => Err(not_alone(STAGED_FILES)),
            _ if word.contains(HOOK_ARGS) => Err(not_alone(HOOK_ARGS)),
            _ => Ok(Word::Literal(word)),
        })
        .collect::<std::result::Result<_, _>>()
        .map(Script::Direct)
}

/// Whether a shell would still be inside quotes at the end of this text.
fn ends_inside_quotes(text: &str) -> bool {
    let mut quote = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, '\'' | '"') => quote = Some(c),
            (Some(open), c) if open == c => quote = None,
            // A backslash protects the next character, except in single quotes.
            (None | Some('"'), '\\') => {
                chars.next();
            }
            _ => {}
        }
    }
    quote.is_some()
}

fn not_alone(placeholder: &str) -> String {
    format!(
        "`{placeholder}` must stand on its own, with spaces around it and no quotes, because it becomes several arguments"
    )
}

/// Finds something like `{staged_file}`, which would otherwise be passed on as plain text.
fn placeholder_typo(run: &str) -> Option<String> {
    for (start, _) in run.match_indices('{') {
        if run[..start].ends_with('$') {
            continue;
        }
        let Some(length) = run[start..].find('}') else {
            continue;
        };
        let word = &run[start..=start + length];
        if word == STAGED_FILES || word == HOOK_ARGS {
            continue;
        }
        if let Some(close) = closest(word, &[STAGED_FILES, HOOK_ARGS]) {
            return Some(format!(
                "unknown placeholder `{word}`. Did you mean `{close}`?"
            ));
        }
    }
    None
}

pub(crate) fn closest<'a>(word: &str, candidates: &[&'a str]) -> Option<&'a str> {
    candidates
        .iter()
        // One slip in a short word, such as "fxi", scores low but is still easy to recognise.
        .filter(|candidate| {
            strsim::jaro_winkler(word, candidate) > 0.85
                || word.len() > 2 && strsim::osa_distance(word, candidate) == 1
        })
        .max_by(|a, b| strsim::jaro_winkler(word, a).total_cmp(&strsim::jaro_winkler(word, b)))
        .copied()
}

/// Rewords serde's unknown key and unknown hook errors and adds a suggestion.
fn explain(message: &str) -> String {
    let kind = if message.starts_with("unknown field") {
        "key"
    } else if message.starts_with("unknown variant") {
        "hook"
    } else {
        return message.trim().to_owned();
    };
    // The text inside backticks is the unknown name, then every valid one.
    let mut names = message.split('`').skip(1).step_by(2);
    let unknown = names.next().unwrap_or_default();
    let valid: Vec<_> = names.collect();
    match closest(unknown, &valid) {
        Some(close) => format!("unknown {kind} `{unknown}`. Did you mean `{close}`?"),
        None => {
            let list: Vec<_> = valid.iter().map(|name| format!("`{name}`")).collect();
            format!(
                "unknown {kind} `{unknown}`. Valid {kind}s: {}",
                list.join(", ")
            )
        }
    }
}
