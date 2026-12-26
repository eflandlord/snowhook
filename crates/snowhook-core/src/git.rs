//! Everything Snowhook asks Git. Nothing here stages, stashes or resets. The only thing it writes
//! is the setting `core.hooksPath`, when `install` takes it back from Husky.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::config::HookName;
use crate::error::{Error, Result};

#[derive(Debug, Clone)]
pub struct Repo {
    /// The top folder of this working copy.
    pub root: PathBuf,
    ignores_env: bool,
}

/// A file touched by a change. `path` is relative to the repository root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    pub deleted: bool,
}

/// What Git does with the lines of a commit message that look like comments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comments {
    Removed,
    Kept,
    /// They stay too, but the message ends at the line with scissors.
    KeptAboveScissors,
}

/// The unstaged edits in the working copy at one moment.
pub struct Unstaged(BTreeMap<PathBuf, Option<u64>>);

impl Repo {
    /// Finds the repository around `dir`. `None` when there is none, or Git is not installed.
    pub fn discover(dir: &Path) -> Result<Option<Self>> {
        Self::find(dir, false)
    }

    /// Like `discover`, but only the folder counts. Git tells its hooks with GIT_DIR and others
    /// which repository they are for, and what a hook starts may be about another one.
    pub fn discover_by_folder(dir: &Path) -> Result<Option<Self>> {
        Self::find(dir, true)
    }

    fn find(dir: &Path, ignores_env: bool) -> Result<Option<Self>> {
        let output = match git_command(dir, ignores_env)
            .args(["rev-parse", "--show-toplevel"])
            .output()
        {
            Ok(output) => output,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(Error::new(format!("cannot run git: {error}"))),
        };
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if stderr.contains("not a git repository") {
                return Ok(None);
            }
            return Err(Error::new(format!("git failed: {}", stderr.trim())));
        }
        Ok(Some(Repo {
            root: path_from_bytes(trim_newline(&output.stdout)),
            ignores_env,
        }))
    }

    /// Whether the index has a file in this folder.
    pub fn tracks_folder(&self, folder: &Path) -> bool {
        // The slash at the end makes sure that a file with this name does not count.
        let mut folder = folder.as_os_str().to_owned();
        folder.push("/");
        self.git([
            OsStr::new("--literal-pathspecs"),
            OsStr::new("ls-files"),
            OsStr::new("--"),
            folder.as_os_str(),
        ])
        .is_ok_and(|files| !files.is_empty())
    }

    /// Whether `dir` is in a bare repository, which has no files on disk.
    pub fn is_bare(dir: &Path) -> bool {
        git_command(dir, false)
            .args(["rev-parse", "--is-bare-repository"])
            .output()
            .is_ok_and(|output| output.status.success() && output.stdout.starts_with(b"true"))
    }

    /// The variables from Git that a command must not get. In a linked worktree they name this
    /// repository, so `git` in a command would use it from every folder, even a temporary one.
    pub fn variables_to_clear(&self) -> Vec<&'static str> {
        let is_set = |name: &str| std::env::var_os(name).is_some();
        if !is_set("GIT_DIR") || is_set("GIT_WORK_TREE") {
            return Vec::new();
        }
        let git_dir = |repo: &Repo| repo.git(["rev-parse", "--absolute-git-dir"]).ok();
        let by_folder = Self::discover_by_folder(&self.root).ok().flatten();
        let Some(by_folder) =
            by_folder.filter(|other| other.root == self.root && git_dir(other) == git_dir(self))
        else {
            return Vec::new();
        };
        let mut names = vec!["GIT_DIR", "GIT_PREFIX"];
        // Any other index stays: `git commit -a` and scripts put what they commit there.
        let index = |repo: &Repo| {
            let path = repo.rev_parse_path(&["--git-path", "index"]).ok()?;
            path.canonicalize().ok()
        };
        if index(self).is_some_and(|path| Some(path) == index(&by_folder)) {
            names.push("GIT_INDEX_FILE");
        }
        names
    }

    fn git(&self, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<Vec<u8>> {
        let mut command = git_command(&self.root, self.ignores_env);
        run_git(command.args(args))
    }

    /// Where Git looks for hooks. It may not exist yet.
    pub fn hooks_dir(&self) -> Result<PathBuf> {
        if let Some((_, value)) = self.hooks_path_settings().last()
            && value.is_empty()
        {
            return Err(Error::new(
                "the Git setting core.hooksPath is empty, so Git runs no hooks at all.\n\
                 See where it is set, and remove it there:\n\
                 \n    git config --show-origin --get-all core.hooksPath",
            ));
        }
        // Asked from the root, because Git gives a relative core.hooksPath as it was written.
        self.rev_parse_path(&["--git-path", "hooks"])
    }

    /// The Git folder shared by all worktrees of this repository.
    pub fn common_dir(&self) -> Result<PathBuf> {
        self.rev_parse_path(&["--git-common-dir"])
    }

    /// The top folder of every working copy of this repository.
    pub fn worktrees(&self) -> Result<Vec<PathBuf>> {
        let output = self.git(["worktree", "list", "--porcelain"])?;
        Ok(output
            .split(|byte| *byte == b'\n')
            .filter_map(|line| line.strip_prefix(b"worktree "))
            .map(|path| path_from_bytes(trim_newline(path)))
            .collect())
    }

    /// Whether `core.hooksPath` names one fixed folder for every repository of this user.
    pub fn hooks_path_is_global(&self) -> bool {
        let args = [
            "config",
            "--type=path",
            "--show-scope",
            "--get",
            "core.hooksPath",
        ];
        let Ok(output) = self.git(args) else {
            return false;
        };
        let output = String::from_utf8_lossy(trim_newline(&output)).into_owned();
        output.split_once('\t').is_some_and(|(scope, path)| {
            matches!(scope, "global" | "system") && Path::new(path).has_root()
        })
    }

    /// Every value of `core.hooksPath` with its scope. The last one counts.
    pub fn hooks_path_settings(&self) -> Vec<(String, String)> {
        let args = [
            "config",
            "--show-scope",
            "--type=path",
            "--get-all",
            "core.hooksPath",
        ];
        // Fails when it is not set.
        let output = self.git(args).unwrap_or_default();
        String::from_utf8_lossy(&output)
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .map(|(scope, value)| (scope.to_owned(), value.to_owned()))
            .collect()
    }

    /// Removes `core.hooksPath` from a scope of this repository, `local` or `worktree`.
    pub fn unset_hooks_path(&self, scope: &str) -> Result<()> {
        let scope = format!("--{scope}");
        self.git(["config", &scope, "--unset-all", "core.hooksPath"])
            .map(drop)
    }

    fn rev_parse_path(&self, args: &[&str]) -> Result<PathBuf> {
        let output = self.git(["rev-parse"].iter().chain(args))?;
        Ok(self.root.join(path_from_bytes(trim_newline(&output))))
    }

    /// Files with one of these names, in any folder and tracked or not, unless they are ignored.
    pub fn find_files(&self, names: &[&str]) -> Result<Vec<PathBuf>> {
        let patterns = names.iter().map(|name| format!(":(glob)**/{name}"));
        let fixed = [
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
        ];
        let output = self.git(fixed.map(String::from).into_iter().chain(patterns))?;
        let mut files: Vec<_> = output
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(path_from_bytes)
            // A tracked file may have been deleted.
            .filter(|path| self.root.join(path).is_file())
            .collect();
        files.sort();
        files.dedup();
        Ok(files)
    }

    pub fn has_remote(&self) -> bool {
        self.git(["remote"]).is_ok_and(|names| !names.is_empty())
    }

    /// Whether the address of a remote names GitHub. A server of a company may have another name.
    pub fn has_github_remote(&self) -> bool {
        self.git(["remote", "--verbose"]).is_ok_and(|list| {
            String::from_utf8_lossy(&list)
                .to_lowercase()
                .contains("github")
        })
    }

    /// Whether a tracked file with this name contains `text`.
    pub fn tracks_file_with(&self, name: &str, text: &str) -> bool {
        let pattern = format!(":(glob)**/{name}");
        // The files on disk, so that a change that is not staged counts.
        self.git([
            "grep",
            "--quiet",
            "--fixed-strings",
            "-e",
            text,
            "--",
            &pattern,
        ])
        .is_ok()
    }

    /// Every tracked file, without submodules.
    pub fn tracked_files(&self) -> Result<Vec<Change>> {
        let output = self.git(["ls-files", "--stage", "-z"])?;
        let mut files: Vec<Change> = output
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty() && !entry.starts_with(SUBMODULE))
            .filter_map(|entry| {
                entry
                    .iter()
                    .position(|byte| *byte == b'\t')
                    .map(|tab| &entry[tab + 1..])
            })
            .map(|path| Change {
                path: path_from_bytes(path),
                deleted: false,
            })
            .collect();
        files.dedup();
        Ok(files)
    }

    pub fn staged_files(&self) -> Result<Vec<Change>> {
        self.changes(["diff", "--cached"], [])
    }

    pub fn staged(&self) -> Result<Staged> {
        let output = self.raw(["diff", "--cached", "--no-abbrev"], [])?;
        let entries = raw_entries(&output)
            .map(|(fields, path)| (path_from_bytes(path), fields.to_owned()))
            .collect();
        Ok(Staged(entries))
    }

    pub fn unstaged(&self) -> Result<Unstaged> {
        let changes = self.changes(["diff"], [])?;
        Ok(Unstaged(
            changes
                .into_iter()
                .map(|change| {
                    let hash = hash_file(&self.root.join(&change.path));
                    (change.path, hash)
                })
                .collect(),
        ))
    }

    /// The files a hook is about. `args` and `stdin` are what Git gave the hook.
    pub fn hook_files(
        &self,
        hook: HookName,
        args: &[OsString],
        stdin: Option<&[u8]>,
    ) -> Result<Vec<Change>> {
        use HookName::*;
        match hook {
            PreCommit | PreMergeCommit | PrepareCommitMsg | CommitMsg | PreApplypatch => {
                self.staged_files()
            }
            PostCommit if self.exists("HEAD^") => self.between("HEAD^".as_ref(), "HEAD".as_ref()),
            PostCommit => self.between(&self.empty_tree()?, "HEAD".as_ref()),
            // Git passes 1 for `merge --squash`, which stages the result without a commit.
            PostMerge if args.first().is_some_and(|squash| squash == "1") => self.staged_files(),
            PostMerge if self.exists("ORIG_HEAD") => {
                self.between("ORIG_HEAD".as_ref(), "HEAD".as_ref())
            }
            PostCheckout if args.len() >= 2 => {
                // Zeros stand for no commit: the old one after a clone, the new one when
                // switching to an orphan branch.
                let commit = |id: &OsString| {
                    if is_zeros(id.as_encoded_bytes()) {
                        self.empty_tree()
                    } else {
                        Ok(id.clone())
                    }
                };
                self.between(&commit(&args[0])?, &commit(&args[1])?)
            }
            PrePush => self.pushed_files(args.first(), stdin),
            _ => self.tracked_files(),
        }
    }

    /// Whether the commit in progress uses an index of its own, as `git commit -a` and
    /// `git commit <file>` do. Git throws it away when the commit fails.
    pub fn has_temporary_index(&self) -> bool {
        std::env::var_os("GIT_INDEX_FILE")
            .is_some_and(|index| Path::new(&index).file_name() != Some(OsStr::new("index")))
    }

    /// Whether a merge is about to be committed.
    pub fn is_merging(&self) -> bool {
        self.exists("MERGE_HEAD")
    }

    /// What happens to comments in the message of the commit whose hook is running.
    pub fn comments(&self) -> Comments {
        // A rebase adds comments of its own to squashed commits, and removes them.
        if self
            .rev_parse_path(&["--git-path", "rebase-merge"])
            .is_ok_and(|folder| folder.exists())
        {
            return Comments::Removed;
        }
        // This is how Git tells its hooks that no editor opens.
        let has_editor = std::env::var_os("GIT_EDITOR").is_none_or(|editor| editor != ":");
        let mode = self.git(["config", "--get", "commit.cleanup"]);
        match (trim_newline(&mode.unwrap_or_default()), has_editor) {
            (b"strip", _) => Comments::Removed,
            (_, false) => Comments::Kept,
            (b"scissors" | b"whitespace" | b"verbatim", true) => Comments::KeptAboveScissors,
            (_, true) => Comments::Removed,
        }
    }

    /// What starts the comment lines that Git removes from commit messages.
    pub fn comment_prefix(&self) -> String {
        let configured = ["core.commentString", "core.commentChar"]
            .iter()
            .find_map(|key| {
                let value = self.git(["config", "--get", key]).ok()?;
                let value = String::from_utf8_lossy(trim_newline(&value)).into_owned();
                (!value.is_empty() && value != "auto").then_some(value)
            });
        configured.unwrap_or_else(|| "#".into())
    }

    fn pushed_files(&self, remote: Option<&OsString>, stdin: Option<&[u8]>) -> Result<Vec<Change>> {
        let Some(stdin) = stdin else {
            // Run by a person: look at every commit that no remote has.
            return if self.exists("HEAD") {
                let changes = self.unpushed("HEAD", None, OsString::from("--remotes"))?;
                self.one_for_each_file(changes, &["HEAD"])
            } else {
                Ok(Vec::new())
            };
        };
        let mut remotes = OsString::from("--remotes=");
        remotes.push(remote.map_or(OsStr::new("*"), |name| name.as_os_str()));
        let stdin = String::from_utf8_lossy(stdin);
        let mut changed = Vec::new();
        let mut tips = Vec::new();
        for line in stdin.lines() {
            // From the right, because the local name can be an expression with spaces.
            let fields: Vec<_> = line.rsplitn(4, ' ').collect();
            let [remote, _, local, _] = fields[..] else {
                continue;
            };
            if is_zeros(local.as_bytes()) {
                continue;
            }
            // The remote's commit may be one that was never fetched.
            let known = (!is_zeros(remote.as_bytes()) && self.exists(remote)).then_some(remote);
            changed.extend(self.unpushed(local, known, remotes.clone())?);
            tips.push(local);
        }
        self.one_for_each_file(changed, &tips)
    }

    fn unpushed(&self, tip: &str, known: Option<&str>, remotes: OsString) -> Result<Vec<Change>> {
        let mut revisions = vec![OsString::from(tip), "--not".into(), remotes];
        revisions.extend(known.map(OsString::from));
        self.changes(LOG, revisions)
    }

    /// One change for each file. When some commits delete a file and others do not, `tips` tell
    /// how it ended up: a merge can keep a file that a later commit on another branch deleted.
    fn one_for_each_file(&self, changes: Vec<Change>, tips: &[&str]) -> Result<Vec<Change>> {
        let mut files: BTreeMap<PathBuf, BTreeSet<bool>> = BTreeMap::new();
        for change in changes {
            files.entry(change.path).or_default().insert(change.deleted);
        }
        let mut present = BTreeSet::new();
        if files.values().any(|deleted| deleted.len() > 1) {
            for tip in tips {
                let args = ["ls-tree", "-r", "-z", "--name-only", "--full-tree", tip];
                let list = self.git(args)?;
                present.extend(list.split(|byte| *byte == 0).map(path_from_bytes));
            }
        }
        Ok(files
            .into_iter()
            .map(|(path, deleted)| Change {
                deleted: if deleted.len() > 1 {
                    !present.contains(&path)
                } else {
                    deleted.contains(&true)
                },
                path,
            })
            .collect())
    }

    fn between(&self, old: &OsStr, new: &OsStr) -> Result<Vec<Change>> {
        for revision in [old, new] {
            if revision.as_encoded_bytes().starts_with(b"-") {
                let revision = revision.to_string_lossy();
                return Err(Error::new(format!("`{revision}` is not a commit")));
            }
        }
        self.changes(["diff"], [old.to_owned(), new.to_owned()])
    }

    /// The ID of a tree with no files. It depends on the repository's hash format.
    fn empty_tree(&self) -> Result<OsString> {
        let id = self.git(["hash-object", "-t", "tree", "--stdin"])?;
        Ok(path_from_bytes(trim_newline(&id)).into_os_string())
    }

    fn exists(&self, revision: &str) -> bool {
        let commit = format!("{revision}^{{commit}}");
        self.git(["rev-parse", "--quiet", "--verify", &commit])
            .is_ok()
    }

    fn changes<const N: usize>(
        &self,
        command: [&str; N],
        revisions: impl IntoIterator<Item = OsString>,
    ) -> Result<Vec<Change>> {
        Ok(parse_raw(&self.raw(command, revisions)?))
    }

    fn raw<const N: usize>(
        &self,
        command: [&str; N],
        revisions: impl IntoIterator<Item = OsString>,
    ) -> Result<Vec<u8>> {
        let mut args: Vec<OsString> = command.map(OsString::from).to_vec();
        args.extend(["--raw", "-z", "--no-renames", "--no-ext-diff"].map(OsString::from));
        args.extend(revisions);
        args.push("--".into());
        self.git(args)
    }
}

/// What is staged: the modes, IDs and status that Git gives each file.
#[derive(Debug, PartialEq, Eq)]
pub struct Staged(BTreeMap<PathBuf, Vec<u8>>);

impl Unstaged {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.0.contains_key(path)
    }

    /// Tracked files whose content differs between the two moments.
    pub fn changed_since(&self, earlier: &Unstaged) -> BTreeSet<PathBuf> {
        differences(&self.0, &earlier.0)
    }
}

impl Staged {
    /// Files that were staged, unstaged or staged differently between the two moments.
    pub fn changed_since(&self, earlier: &Staged) -> BTreeSet<PathBuf> {
        differences(&self.0, &earlier.0)
    }
}

fn differences<T: PartialEq>(
    now: &BTreeMap<PathBuf, T>,
    earlier: &BTreeMap<PathBuf, T>,
) -> BTreeSet<PathBuf> {
    now.keys()
        .chain(earlier.keys())
        .filter(|path| now.get(*path) != earlier.get(*path))
        .cloned()
        .collect()
}

/// Lists the files of each commit. `-c` adds what a merge changed by hand, and nothing that
/// came unchanged from either side. `--root` includes the first commit, whatever `log.showRoot` is.
const LOG: [&str; 5] = ["log", "--format=", "-c", "--root", "--no-show-signature"];

/// The mode Git gives a submodule.
const SUBMODULE: &[u8] = b"160000";

/// Reads `:<old mode> <new mode> <old id> <new id> <status>` NUL `<path>` NUL, repeated.
/// A merge has one more colon, mode and ID, and a letter of status for each parent.
fn raw_entries(output: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut parts = output.split(|byte| *byte == 0);
    std::iter::from_fn(move || {
        loop {
            let fields = parts.next()?.trim_ascii_start();
            if fields.starts_with(b":") {
                return Some((fields, parts.next()?));
            }
        }
    })
}

/// The changes in the output of `--raw`, without submodules.
fn parse_raw(output: &[u8]) -> Vec<Change> {
    raw_entries(output)
        .filter_map(|(fields, path)| {
            let colons = fields.iter().take_while(|byte| **byte == b':').count();
            let fields: Vec<_> = fields[colons..].split(|byte| *byte == b' ').collect();
            let mut modes = fields.iter().take(colons + 1);
            (!modes.any(|mode| *mode == SUBMODULE)).then(|| Change {
                path: path_from_bytes(path),
                deleted: fields.last().is_some_and(|status| status.starts_with(b"D")),
            })
        })
        .collect()
}

/// `None` for anything that is not a normal file or a symlink, such as a pipe.
fn hash_file(path: &Path) -> Option<u64> {
    let kind = path.symlink_metadata().ok()?.file_type();
    let mut hasher = DefaultHasher::new();
    if kind.is_symlink() {
        std::fs::read_link(path).ok()?.hash(&mut hasher);
    } else if kind.is_file() {
        std::fs::read(path).ok()?.hash(&mut hasher);
    } else {
        return None;
    }
    Some(hasher.finish())
}

fn is_zeros(id: &[u8]) -> bool {
    !id.is_empty() && id.iter().all(|byte| *byte == b'0')
}

/// Whether there is a `git` to start.
pub fn is_installed() -> bool {
    which::which("git").is_ok()
}

fn git_command(dir: &Path, ignores_env: bool) -> Command {
    let mut command = Command::new("git");
    if ignores_env {
        for name in [
            "DIR",
            "COMMON_DIR",
            "WORK_TREE",
            "INDEX_FILE",
            "OBJECT_DIRECTORY",
            "PREFIX",
        ] {
            command.env_remove(format!("GIT_{name}"));
        }
    }
    command
        .current_dir(dir)
        // Without this, reading the status could rewrite the index while Git is using it.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C");
    command
}

fn run_git(command: &mut Command) -> Result<Vec<u8>> {
    let Output {
        status,
        stdout,
        stderr,
    } = command
        .output()
        .map_err(|error| Error::new(format!("cannot run git: {error}")))?;
    if status.success() {
        Ok(stdout)
    } else {
        let args: Vec<_> = command.get_args().map(OsStr::to_string_lossy).collect();
        Err(Error::new(format!(
            "`git {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&stderr).trim()
        )))
    }
}

fn trim_newline(bytes: &[u8]) -> &[u8] {
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    bytes.strip_suffix(b"\r").unwrap_or(bytes)
}

#[cfg(unix)]
fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(OsStr::from_bytes(bytes))
}

#[cfg(not(unix))]
fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}
