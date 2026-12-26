//! Runs the commands of one hook.

use std::collections::{BTreeSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Process, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::{Command, Hook, HookName, Script, Word, hook_arg_variable};
use crate::error::{Error, Result};
use crate::git::{Change, Repo, Staged, Unstaged};

/// How long a command gets to stop by itself after Ctrl+C.
const GRACE: Duration = Duration::from_secs(3);

pub struct Run<'a> {
    pub repo: &'a Repo,
    pub name: HookName,
    pub hook: &'a Hook,
    /// What Git passed to the hook.
    pub args: &'a [OsString],
    pub stdin: Option<&'a [u8]>,
    pub all_files: bool,
    /// Set this to stop: running commands are ended and the rest are not started.
    pub interrupted: &'a AtomicBool,
}

pub enum Event<'a> {
    /// These staged files also have edits that are not staged.
    PartlyStaged {
        files: &'a [PathBuf],
        /// A command that will run is allowed to stage files.
        may_be_added: bool,
    },
    Started(&'a str),
    Finished(&'a Outcome),
}

#[derive(Debug)]
pub struct Outcome {
    pub name: String,
    pub status: Status,
    pub duration: Duration,
    /// Everything the command printed, in order.
    pub output: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Status {
    Passed,
    /// Why it failed, such as "exit code 1".
    Failed(String),
    /// Why it did not run.
    Skipped(&'static str),
    Interrupted,
}

#[derive(Debug, Default)]
pub struct Report {
    pub outcomes: Vec<Outcome>,
    /// Tracked files that a pre-commit command changed.
    pub changed_files: Vec<PathBuf>,
    /// Files that a pre-commit command staged or unstaged without permission.
    pub staged_files: Vec<PathBuf>,
    /// Whether Git forgets what was staged when the commit fails.
    pub forgets_staged: bool,
    pub interrupted: bool,
}

impl Report {
    pub fn passed(&self) -> bool {
        let fine =
            |outcome: &Outcome| matches!(outcome.status, Status::Passed | Status::Skipped(_));
        !self.interrupted
            && self.changed_files.is_empty()
            && self.staged_files.is_empty()
            && self.outcomes.iter().all(fine)
    }
}

/// A command with its files worked out.
struct Job<'a> {
    command: &'a Command,
    dir: PathBuf,
    /// `None` when the command has nothing to do.
    files: Option<Vec<OsString>>,
    /// Variables from Git that the command does not get.
    cleared: Vec<&'static str>,
}

/// Notices what pre-commit commands do to tracked files and to what is staged.
struct Watch {
    unstaged: Unstaged,
    staged: Staged,
    changed_files: BTreeSet<PathBuf>,
    staged_files: BTreeSet<PathBuf>,
}

impl Watch {
    fn start(repo: &Repo) -> Result<Self> {
        let (unstaged, staged) = Self::read(repo)?;
        Ok(Watch {
            unstaged,
            staged,
            changed_files: BTreeSet::new(),
            staged_files: BTreeSet::new(),
        })
    }

    fn read(repo: &Repo) -> Result<(Unstaged, Staged)> {
        thread::scope(|scope| {
            let staged = scope.spawn(|| repo.staged());
            let unstaged = repo.unstaged()?;
            let staged = staged.join().expect("reading the index does not panic");
            Ok((unstaged, staged?))
        })
    }

    /// Records what changed since the last look.
    fn look(&mut self, repo: &Repo, may_stage: bool) -> Result<()> {
        let (unstaged, staged) = Self::read(repo)?;
        let staged_files = staged.changed_since(&self.staged);
        let changed_files = unstaged.changed_since(&self.unstaged);
        self.changed_files
            .extend(changed_files.difference(&staged_files).cloned());
        if !may_stage {
            self.staged_files.extend(staged_files);
        }
        (self.unstaged, self.staged) = (unstaged, staged);
        Ok(())
    }
}

impl Run<'_> {
    /// Runs the hook, reporting progress through `on_event`. Outcomes come back in config order.
    pub fn execute(&self, mut on_event: impl FnMut(Event)) -> Result<Report> {
        // Both answers come from Git, so ask at the same time.
        let (jobs, before) = thread::scope(|scope| {
            let before =
                (self.name == HookName::PreCommit).then(|| scope.spawn(|| Watch::start(self.repo)));
            let jobs = self.jobs();
            let before =
                before.map(|thread| thread.join().expect("reading the status does not panic"));
            Ok((jobs?, before.transpose()?))
        })?;
        let runs_any = jobs.iter().any(|job| job.files.is_some());
        let mut watch = before.filter(|_| runs_any);
        if let Some(unstaged) = watch
            .as_ref()
            .map(|watch| &watch.unstaged)
            .filter(|unstaged| !unstaged.is_empty())
        {
            let staged = self.repo.staged_files()?;
            let partly: Vec<_> = staged
                .into_iter()
                .map(|file| file.path)
                .filter(|path| unstaged.contains(path))
                .collect();
            if !partly.is_empty() {
                on_event(Event::PartlyStaged {
                    files: &partly,
                    may_be_added: may_stage(&jobs),
                });
            }
        }

        let outcomes = self.run_jobs(&jobs, watch.as_mut(), &mut on_event);

        let (changed_files, staged_files) = match watch {
            Some(mut watch) => {
                // Commands that run at the same time cannot be told apart.
                watch.look(self.repo, self.hook.parallel && may_stage(&jobs))?;
                (watch.changed_files, watch.staged_files)
            }
            None => Default::default(),
        };
        Ok(Report {
            outcomes,
            changed_files: changed_files.into_iter().collect(),
            staged_files: staged_files.into_iter().collect(),
            forgets_staged: self.repo.has_temporary_index(),
            interrupted: self.stopping(),
        })
    }

    fn stopping(&self) -> bool {
        self.interrupted.load(Ordering::SeqCst)
    }

    fn jobs(&self) -> Result<Vec<Job<'_>>> {
        let mut changes: Option<Vec<Change>> = None;
        let mut jobs = Vec::new();
        let cleared = self.repo.variables_to_clear();
        for command in &self.hook.commands {
            let base = Path::new(command.cwd.as_deref().unwrap_or(""));
            let dir = self.repo.root.join(base);
            let has_dir = dir.is_dir();
            let no_folder = || {
                Error::new(format!(
                    "the `cwd` of command `{}` is not a folder: {}",
                    command.name,
                    dir.display()
                ))
            };
            // A sparse checkout leaves out folders that Git does know.
            if !has_dir && !self.repo.tracks_folder(base) {
                return Err(no_folder());
            }
            let uses_files = command.run.uses_staged_files();
            let files = if uses_files || command.files.has_glob() || command.cwd.is_some() {
                if changes.is_none() {
                    changes = Some(if self.all_files {
                        self.repo.tracked_files()?
                    } else {
                        self.repo.hook_files(self.name, self.args, self.stdin)?
                    });
                }
                let relevant = changes
                    .iter()
                    .flatten()
                    .filter_map(|change| Some((change, change.path.strip_prefix(base).ok()?)))
                    .filter(|(_, path)| command.files.matches(path));
                if uses_files {
                    let files: Vec<_> = relevant
                        .filter(|(change, _)| !change.deleted && self.is_file(&change.path))
                        .map(|(_, path)| as_argument(path))
                        .collect();
                    (!files.is_empty()).then_some(files)
                } else {
                    (relevant.count() > 0).then(Vec::new)
                }
            } else {
                Some(Vec::new())
            };
            if !has_dir && files.is_some() && !self.all_files {
                return Err(Error::new(format!(
                    "files in the folder {} changed, but it is not checked out, so `{}` cannot check them. \
                     Get it with `git sparse-checkout add {0}` or `git checkout -- {0}`",
                    base.display(),
                    command.name
                )));
            }
            jobs.push(Job {
                command,
                files: files.filter(|_| has_dir),
                dir,
                cleared: cleared.clone(),
            });
        }
        Ok(jobs)
    }

    /// Links are left out, because they have no content of their own. Some tools refuse them.
    fn is_file(&self, path: &Path) -> bool {
        let file = self.repo.root.join(path).symlink_metadata();
        file.is_ok_and(|file| !file.is_symlink())
    }

    fn run_jobs(
        &self,
        jobs: &[Job],
        watch: Option<&mut Watch>,
        on_event: &mut impl FnMut(Event),
    ) -> Vec<Outcome> {
        enum Message {
            Started(usize),
            Finished(usize, Outcome),
        }
        let workers = if self.hook.parallel {
            thread::available_parallelism()
                .map_or(4, usize::from)
                .min(jobs.len())
        } else {
            1
        };
        let queue = Mutex::new((0..jobs.len()).collect::<VecDeque<_>>());
        let failed = AtomicBool::new(false);
        let watch = Mutex::new(watch);
        let mut outcomes: Vec<Option<Outcome>> = jobs.iter().map(|_| None).collect();
        thread::scope(|scope| {
            let (sender, receiver) = mpsc::channel();
            for _ in 0..workers {
                let sender = sender.clone();
                let (queue, failed, watch) = (&queue, &failed, &watch);
                scope.spawn(move || {
                    loop {
                        let next = queue
                            .lock()
                            .unwrap_or_else(|lock| lock.into_inner())
                            .pop_front();
                        let Some(index) = next else { break };
                        let job = &jobs[index];
                        let skipped = if job.files.is_none() {
                            Some("no matching files")
                        } else if self.stopping() {
                            Some("interrupted")
                        } else if !self.hook.parallel && failed.load(Ordering::SeqCst) {
                            Some("an earlier command failed")
                        } else {
                            None
                        };
                        let start = Instant::now();
                        let (status, output) = match (skipped, &job.files) {
                            (None, Some(files)) => {
                                let _ = sender.send(Message::Started(index));
                                if job.command.stages_files && !self.hook.parallel {
                                    let mut watch =
                                        watch.lock().unwrap_or_else(|lock| lock.into_inner());
                                    self.run_and_let_stage(job, files, watch.as_deref_mut())
                                } else {
                                    self.run_command(job, files)
                                }
                            }
                            (reason, _) => {
                                (Status::Skipped(reason.unwrap_or_default()), Vec::new())
                            }
                        };
                        if matches!(status, Status::Failed(_)) {
                            failed.store(true, Ordering::SeqCst);
                        }
                        let outcome = Outcome {
                            name: job.command.name.clone(),
                            status,
                            duration: start.elapsed(),
                            output,
                        };
                        let _ = sender.send(Message::Finished(index, outcome));
                    }
                });
            }
            drop(sender);
            for message in receiver {
                match message {
                    Message::Started(index) => on_event(Event::Started(&jobs[index].command.name)),
                    Message::Finished(index, outcome) => {
                        on_event(Event::Finished(&outcome));
                        outcomes[index] = Some(outcome);
                    }
                }
            }
        });
        outcomes.into_iter().flatten().collect()
    }

    /// Looks before and after the command, so that its permission covers no other command.
    fn run_and_let_stage(
        &self,
        job: &Job,
        files: &[OsString],
        watch: Option<&mut Watch>,
    ) -> (Status, Vec<u8>) {
        let Some(watch) = watch else {
            return self.run_command(job, files);
        };
        if let Err(error) = watch.look(self.repo, false) {
            return (Status::Failed(error.to_string()), Vec::new());
        }
        let (status, output) = self.run_command(job, files);
        match watch.look(self.repo, true) {
            Err(error) if status == Status::Passed => (Status::Failed(error.to_string()), output),
            _ => (status, output),
        }
    }

    fn run_command(&self, job: &Job, files: &[OsString]) -> (Status, Vec<u8>) {
        let program = match self.program(job.command) {
            Ok(program) => program,
            Err(problem) => return (Status::Failed(problem), Vec::new()),
        };
        let mut output = Vec::new();
        let mut status = Status::Passed;
        for batch in batches(files, argument_limit(&program.path)) {
            let mut process = Process::new(&program.path);
            for argument in &program.arguments {
                let arguments = match argument {
                    Argument::Fixed(argument) => std::slice::from_ref(argument),
                    Argument::Files => batch,
                };
                if program.is_shell {
                    add_shell_arguments(&mut process, arguments);
                } else {
                    process.args(arguments);
                }
            }
            for name in &job.cleared {
                process.env_remove(name);
            }
            process.current_dir(&job.dir);
            if let (Some(path), _) = search_path(self.repo, job.command) {
                process.env("PATH", path);
            }
            process.envs(&job.command.env);
            if program.is_shell {
                for (index, argument) in self.args.iter().enumerate() {
                    process.env(hook_arg_variable(index + 1), argument);
                }
            }
            match self.run_process(process, &mut output) {
                Ok(End::Success) => {}
                Ok(End::Failure(reason)) => status = Status::Failed(reason),
                Ok(End::WantsTerminal) => {
                    let problem = "it tried to use the terminal, which a hook cannot do";
                    return (Status::Failed(problem.into()), output);
                }
                Ok(End::Interrupted) => return (Status::Interrupted, output),
                Err(error) => {
                    let problem = format!("cannot run {}: {error}", program.path.display());
                    return (Status::Failed(problem), output);
                }
            }
        }
        (status, output)
    }

    fn program(&self, command: &Command) -> std::result::Result<Program, String> {
        let (path, dir) = search_path(self.repo, command);
        match &command.run {
            Script::Shell(line) => {
                let line = Script::shell_line(line, self.args.len());
                let shell = require_shell(path.as_deref(), &dir)?;
                // The second "sh" becomes $0, so the files start at $1.
                let fixed = ["-c".into(), OsString::from(line), "sh".into()];
                let mut arguments: Vec<_> = fixed.into_iter().map(Argument::Fixed).collect();
                arguments.push(Argument::Files);
                Ok(Program {
                    path: shell,
                    is_shell: true,
                    arguments,
                })
            }
            Script::Direct(words) => {
                let mut arguments = Vec::new();
                for word in words {
                    match word {
                        Word::Literal(text) => arguments.push(Argument::Fixed(text.into())),
                        Word::StagedFiles => arguments.push(Argument::Files),
                        Word::HookArgs => {
                            arguments.extend(self.args.iter().cloned().map(Argument::Fixed));
                        }
                    }
                }
                if arguments.is_empty() {
                    return Err("there is no program to run".into());
                }
                let Argument::Fixed(name) = arguments.remove(0) else {
                    return Err("`run` must start with a program, not {staged_files}".into());
                };
                let path = find_program(&name, path, &dir)?;
                Ok(Program {
                    path,
                    is_shell: false,
                    arguments,
                })
            }
        }
    }

    /// Runs one process to its end.
    ///
    /// Output and stdin go through temporary files rather than pipes. A background process that
    /// outlives the command would keep a pipe open and hang the hook.
    fn run_process(&self, mut process: Process, output: &mut Vec<u8>) -> io::Result<End> {
        let mut captured = tempfile::tempfile()?;
        process
            .stdout(captured.try_clone()?)
            .stderr(captured.try_clone()?);
        process.stdin(match self.stdin {
            Some(bytes) => Stdio::from(file_with(bytes)?),
            None => Stdio::null(),
        });
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            process.process_group(0);
        }
        let mut child = process.spawn()?;
        let end = self.wait(&mut child)?;
        captured.rewind()?;
        captured.read_to_end(output)?;
        Ok(end)
    }

    fn wait(&self, child: &mut Child) -> io::Result<End> {
        let mut pause = Duration::from_millis(1);
        loop {
            let end = poll(child)?;
            if self.stopping() {
                stop(child, end.is_some_and(|end| end != End::WantsTerminal))?;
                return Ok(End::Interrupted);
            }
            match end {
                Some(End::WantsTerminal) => {
                    stop(child, false)?;
                    return Ok(End::WantsTerminal);
                }
                Some(end) => return Ok(end),
                None => {}
            }
            thread::sleep(pause);
            pause = (pause * 2).min(Duration::from_millis(20));
        }
    }
}

/// How a process ended.
#[derive(Debug, PartialEq, Eq)]
enum End {
    Success,
    /// The reason, such as "exit code 1".
    Failure(String),
    /// The system paused it, because a background process may not use the terminal.
    WantsTerminal,
    Interrupted,
}

/// How the process ended, or `None` while it runs. The standard library cannot see that a process
/// was paused, and a paused process would hang the hook without a word.
#[cfg(unix)]
fn poll(child: &mut Child) -> io::Result<Option<End>> {
    use nix::sys::signal::Signal;
    use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
    let status = waitpid(
        process_id(child)?,
        Some(WaitPidFlag::WNOHANG | WaitPidFlag::WUNTRACED),
    )?;
    Ok(match status {
        WaitStatus::Exited(_, 0) => Some(End::Success),
        WaitStatus::Exited(_, code) => Some(End::Failure(format!("exit code {code}"))),
        WaitStatus::Signaled(_, signal, _) => Some(End::Failure(format!("stopped by {signal}"))),
        WaitStatus::Stopped(_, Signal::SIGTTIN | Signal::SIGTTOU) => Some(End::WantsTerminal),
        _ => None,
    })
}

#[cfg(not(unix))]
fn poll(child: &mut Child) -> io::Result<Option<End>> {
    Ok(child.try_wait()?.map(|exit| match exit.code() {
        _ if exit.success() => End::Success,
        Some(code) => End::Failure(format!("exit code {code}")),
        None => End::Failure("no exit code".into()),
    }))
}

struct Program {
    path: PathBuf,
    is_shell: bool,
    arguments: Vec<Argument>,
}

enum Argument {
    Fixed(OsString),
    Files,
}

#[cfg(not(windows))]
fn add_shell_arguments(process: &mut Process, arguments: &[OsString]) {
    process.args(arguments);
}

/// The `sh` of Git for Windows splits its command line with its own rules. Unlike other programs,
/// it gives meaning to single quotes, and to wildcards that are not in quotes.
#[cfg(windows)]
fn add_shell_arguments(process: &mut Process, arguments: &[OsString]) {
    use std::os::windows::process::CommandExt;
    for argument in arguments {
        let text = argument.to_string_lossy();
        let escaped = text.replace('\\', r"\\").replace('"', "\\\"");
        process.raw_arg(format!("\"{escaped}\""));
    }
}

/// Asks the command and everything it started to stop, then forces it after [`GRACE`]. A process
/// that outlives its parent gets the same time, because it may be in the middle of a file.
fn stop(child: &mut Child, mut ended: bool) -> io::Result<()> {
    ask_to_stop(child);
    let deadline = Instant::now() + GRACE;
    loop {
        ended = ended || matches!(poll(child)?, Some(End::Success | End::Failure(_)));
        if ended && !group_is_alive(child) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            force_stop(child);
            if ended {
                return Ok(());
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(unix)]
fn process_id(child: &Child) -> io::Result<nix::unistd::Pid> {
    i32::try_from(child.id())
        .map(nix::unistd::Pid::from_raw)
        .map_err(io::Error::other)
}

#[cfg(unix)]
fn signal_group(child: &Child, signal: nix::sys::signal::Signal) {
    if let Ok(id) = process_id(child) {
        // Fails only when the whole group is already gone.
        let _ = nix::sys::signal::killpg(id, signal);
    }
}

#[cfg(unix)]
fn group_is_alive(child: &Child) -> bool {
    process_id(child).is_ok_and(|id| nix::sys::signal::killpg(id, None).is_ok())
}

#[cfg(unix)]
fn ask_to_stop(child: &Child) {
    signal_group(child, nix::sys::signal::Signal::SIGTERM);
    // A paused process only notices the request once it continues.
    signal_group(child, nix::sys::signal::Signal::SIGCONT);
}

#[cfg(unix)]
fn force_stop(child: &mut Child) {
    signal_group(child, nix::sys::signal::Signal::SIGKILL);
}

/// Windows sends Ctrl+C to every process in the console, so they have already been asked.
#[cfg(not(unix))]
fn ask_to_stop(_: &Child) {}

#[cfg(not(unix))]
fn group_is_alive(_: &Child) -> bool {
    false
}

#[cfg(not(unix))]
fn force_stop(child: &mut Child) {
    let id = child.id().to_string();
    let _ = Process::new("taskkill")
        .args(["/T", "/F", "/PID", &id])
        .output();
    let _ = child.kill();
}

fn file_with(bytes: &[u8]) -> io::Result<File> {
    let mut file = tempfile::tempfile()?;
    file.write_all(bytes)?;
    file.rewind()?;
    Ok(file)
}

fn may_stage(jobs: &[Job]) -> bool {
    jobs.iter()
        .any(|job| job.files.is_some() && job.command.stages_files)
}

/// Programs read `-x` as an option, and some read `@x` as a list of arguments. `./-x` is safe.
fn as_argument(path: &Path) -> OsString {
    if matches!(
        path.as_os_str().as_encoded_bytes().first(),
        Some(b'-' | b'@')
    ) {
        let mut argument = OsString::from("./");
        argument.push(path);
        argument
    } else {
        path.as_os_str().to_owned()
    }
}

/// How many bytes of file names fit in one command line, with room to spare.
fn argument_limit(program: &Path) -> usize {
    let is_batch_file = program.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
    });
    match (cfg!(windows), is_batch_file) {
        (true, true) => 6_000,
        (true, false) => 24_000,
        (false, _) => 128 * 1024,
    }
}

/// Splits the files so each batch fits. No files still means one run.
fn batches(files: &[OsString], limit: usize) -> Vec<&[OsString]> {
    let mut batches = Vec::new();
    let (mut start, mut size) = (0, 0);
    for (index, file) in files.iter().enumerate() {
        let length = file.len() + 3;
        if size + length > limit && index > start {
            batches.push(&files[start..index]);
            (start, size) = (index, 0);
        }
        size += length;
    }
    batches.push(&files[start..]);
    batches
}

/// Where package managers put the tools of a project.
const TOOLS: [&str; 3] = ["node_modules/.bin", ".venv/bin", ".venv/Scripts"];

/// The PATH a command gets, and the folder it runs in. The project's own tools come first, from
/// the nearest folder up to the root.
fn search_path(repo: &Repo, command: &Command) -> (Option<OsString>, PathBuf) {
    let cwd = Path::new(command.cwd.as_deref().unwrap_or(""));
    let dir = repo.root.join(cwd);
    if let Some(own) = command.env.get("PATH") {
        return (Some(own.into()), dir);
    }
    let path = std::env::var_os("PATH");
    let mut folders: Vec<_> = cwd
        .ancestors()
        .flat_map(|folder| TOOLS.map(|tools| repo.root.join(folder).join(tools)))
        .filter(|folder| folder.is_dir())
        .collect();
    if folders.is_empty() {
        return (path, dir);
    }
    folders.extend(path.iter().flat_map(std::env::split_paths));
    // This fails when a folder has the character that separates them.
    (std::env::join_paths(folders).ok().or(path), dir)
}

fn find_program(
    name: &OsStr,
    path: Option<OsString>,
    dir: &Path,
) -> std::result::Result<PathBuf, String> {
    which::which_in(name, path, dir).map_err(|_| {
        format!(
            "`{}` was not found. Is it installed and on your PATH?",
            name.to_string_lossy()
        )
    })
}

fn require_shell(path: Option<&OsStr>, dir: &Path) -> std::result::Result<PathBuf, String> {
    find_shell(path, dir)
        .ok_or_else(|| "`sh` was not found. On Windows it comes with Git for Windows".into())
}

/// Whether the program that a command starts can be found. The error is the explanation.
pub(crate) fn check_program(repo: &Repo, command: &Command) -> std::result::Result<(), String> {
    let (path, dir) = search_path(repo, command);
    if !dir.is_dir() {
        return Err(format!("the folder {} does not exist", dir.display()));
    }
    match &command.run {
        Script::Shell(_) => require_shell(path.as_deref(), &dir).map(drop),
        Script::Direct(words) => match words.first() {
            Some(Word::Literal(name)) => find_program(OsStr::new(name), path, &dir).map(drop),
            _ => Ok(()),
        },
    }
}

fn find_shell(path: Option<&OsStr>, dir: &Path) -> Option<PathBuf> {
    if let Ok(shell) = which::which_in("sh", path, dir) {
        return Some(shell);
    }
    if !cfg!(windows) {
        return None;
    }
    // Git for Windows keeps sh next to itself, but usually only puts git on the PATH.
    let output = Process::new("git").arg("--exec-path").output().ok()?;
    let exec_path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    exec_path
        .ancestors()
        .flat_map(|folder| [folder.join("bin/sh.exe"), folder.join("usr/bin/sh.exe")])
        .find(|shell| shell.is_file())
}
