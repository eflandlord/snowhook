//! Runs the commands of one hook.

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Process, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::{Command, Hook, HookName, Script, Word};
use crate::error::{Error, Result};
use crate::git::{Change, Repo};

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
    PartlyStaged(&'a [PathBuf]),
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
    pub interrupted: bool,
}

impl Report {
    pub fn passed(&self) -> bool {
        let fine =
            |outcome: &Outcome| matches!(outcome.status, Status::Passed | Status::Skipped(_));
        !self.interrupted && self.changed_files.is_empty() && self.outcomes.iter().all(fine)
    }
}

/// A command with its files worked out.
struct Job<'a> {
    command: &'a Command,
    dir: PathBuf,
    /// `None` when the command has nothing to do.
    files: Option<Vec<OsString>>,
}

impl Run<'_> {
    /// Runs the hook, reporting progress through `on_event`. Outcomes come back in config order.
    pub fn execute(&self, mut on_event: impl FnMut(Event)) -> Result<Report> {
        // Both answers come from Git, so ask at the same time.
        let (jobs, before) = thread::scope(|scope| {
            let before =
                (self.name == HookName::PreCommit).then(|| scope.spawn(|| self.repo.unstaged()));
            let jobs = self.jobs();
            let before =
                before.map(|thread| thread.join().expect("reading the status does not panic"));
            Ok((jobs?, before.transpose()?))
        })?;
        let runs_any = jobs.iter().any(|job| job.files.is_some());
        let before = before.filter(|_| runs_any);
        if let Some(unstaged) = before.as_ref().filter(|unstaged| !unstaged.is_empty()) {
            let staged = self.repo.staged_files()?;
            let partly: Vec<_> = staged
                .into_iter()
                .map(|file| file.path)
                .filter(|path| unstaged.contains(path))
                .collect();
            if !partly.is_empty() {
                on_event(Event::PartlyStaged(&partly));
            }
        }

        let outcomes = self.run_jobs(&jobs, &mut on_event);

        let changed_files = match before {
            Some(before) => self.repo.unstaged()?.changed_since(&before),
            None => Vec::new(),
        };
        Ok(Report {
            outcomes,
            changed_files,
            interrupted: self.stopping(),
        })
    }

    fn stopping(&self) -> bool {
        self.interrupted.load(Ordering::SeqCst)
    }

    fn jobs(&self) -> Result<Vec<Job<'_>>> {
        let mut changes: Option<Vec<Change>> = None;
        let mut jobs = Vec::new();
        for command in &self.hook.commands {
            let dir = self.repo.root.join(command.cwd.as_deref().unwrap_or(""));
            if !dir.is_dir() {
                return Err(Error::new(format!(
                    "the `cwd` of command `{}` is not a folder: {}",
                    command.name,
                    dir.display()
                )));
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
                let base = Path::new(command.cwd.as_deref().unwrap_or(""));
                let relevant = changes
                    .iter()
                    .flatten()
                    .filter_map(|change| Some((change, change.path.strip_prefix(base).ok()?)))
                    .filter(|(_, path)| command.files.matches(path));
                if uses_files {
                    let files: Vec<_> = relevant
                        .filter(|(change, _)| {
                            !change.deleted
                                && self.repo.root.join(&change.path).symlink_metadata().is_ok()
                        })
                        .map(|(_, path)| as_argument(path))
                        .collect();
                    (!files.is_empty()).then_some(files)
                } else {
                    (relevant.count() > 0).then(Vec::new)
                }
            } else {
                Some(Vec::new())
            };
            jobs.push(Job {
                command,
                dir,
                files,
            });
        }
        Ok(jobs)
    }

    fn run_jobs(&self, jobs: &[Job], on_event: &mut impl FnMut(Event)) -> Vec<Outcome> {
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
        let mut outcomes: Vec<Option<Outcome>> = jobs.iter().map(|_| None).collect();
        thread::scope(|scope| {
            let (sender, receiver) = mpsc::channel();
            for _ in 0..workers {
                let sender = sender.clone();
                let (queue, failed) = (&queue, &failed);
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
                                self.run_command(job, files)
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
                match argument {
                    Argument::Fixed(argument) => process.arg(argument),
                    Argument::Files => process.args(batch),
                };
            }
            process.current_dir(&job.dir).envs(&job.command.env);
            match self.run_process(process, &mut output) {
                Ok(Some(exit)) if exit.success() => {}
                Ok(Some(exit)) => status = Status::Failed(describe(exit)),
                Ok(None) => return (Status::Interrupted, output),
                Err(error) => {
                    let problem = format!("cannot run {}: {error}", program.path.display());
                    return (Status::Failed(problem), output);
                }
            }
        }
        (status, output)
    }

    fn program(&self, command: &Command) -> std::result::Result<Program, String> {
        let dir = self.repo.root.join(command.cwd.as_deref().unwrap_or(""));
        let path = command
            .env
            .get("PATH")
            .map(OsString::from)
            .or_else(|| std::env::var_os("PATH"));
        match &command.run {
            Script::Shell(line) => {
                let quoted: Vec<_> = self
                    .args
                    .iter()
                    .map(|argument| {
                        format!("'{}'", argument.to_string_lossy().replace('\'', r"'\''"))
                    })
                    .collect();
                let line = Script::shell_line(line, &quoted.join(" "));
                let shell = find_shell(path.as_deref(), &dir)
                    .ok_or("`sh` was not found. On Windows it comes with Git for Windows")?;
                // The second "sh" becomes $0, so the files start at $1.
                let fixed = ["-c".into(), OsString::from(line), "sh".into()];
                let mut arguments: Vec<_> = fixed.into_iter().map(Argument::Fixed).collect();
                arguments.push(Argument::Files);
                Ok(Program {
                    path: shell,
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
                let path = which::which_in(&name, path, dir).map_err(|_| {
                    format!(
                        "`{}` was not found. Is it installed and on your PATH?",
                        name.to_string_lossy()
                    )
                })?;
                Ok(Program { path, arguments })
            }
        }
    }

    /// Runs one process to its end. `None` means it was stopped by Ctrl+C.
    ///
    /// Output and stdin go through temporary files rather than pipes. A background process that
    /// outlives the command would keep a pipe open and hang the hook.
    fn run_process(
        &self,
        mut process: Process,
        output: &mut Vec<u8>,
    ) -> io::Result<Option<ExitStatus>> {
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
        let exit = self.wait(&mut child)?;
        captured.rewind()?;
        captured.read_to_end(output)?;
        Ok(exit)
    }

    fn wait(&self, child: &mut Child) -> io::Result<Option<ExitStatus>> {
        let mut pause = Duration::from_millis(1);
        loop {
            if let Some(exit) = child.try_wait()? {
                return Ok((!self.stopping()).then_some(exit));
            }
            if self.stopping() {
                stop(child)?;
                return Ok(None);
            }
            thread::sleep(pause);
            pause = (pause * 2).min(Duration::from_millis(20));
        }
    }
}

struct Program {
    path: PathBuf,
    arguments: Vec<Argument>,
}

enum Argument {
    Fixed(OsString),
    Files,
}

/// Asks the command and everything it started to stop, then forces it after [`GRACE`].
fn stop(child: &mut Child) -> io::Result<()> {
    ask_to_stop(child);
    let deadline = Instant::now() + GRACE;
    while Instant::now() < deadline && child.try_wait()?.is_none() {
        thread::sleep(Duration::from_millis(10));
    }
    force_stop(child);
    child.wait()?;
    Ok(())
}

#[cfg(unix)]
fn signal_group(child: &Child, signal: nix::sys::signal::Signal) {
    if let Ok(id) = i32::try_from(child.id()) {
        // Fails only when the whole group is already gone.
        let _ = nix::sys::signal::killpg(nix::unistd::Pid::from_raw(id), signal);
    }
}

#[cfg(unix)]
fn ask_to_stop(child: &Child) {
    signal_group(child, nix::sys::signal::Signal::SIGTERM);
}

#[cfg(unix)]
fn force_stop(child: &mut Child) {
    signal_group(child, nix::sys::signal::Signal::SIGKILL);
}

/// Windows sends Ctrl+C to every process in the console, so they have already been asked.
#[cfg(not(unix))]
fn ask_to_stop(_: &Child) {}

#[cfg(not(unix))]
fn force_stop(child: &mut Child) {
    let id = child.id().to_string();
    let _ = Process::new("taskkill")
        .args(["/T", "/F", "/PID", &id])
        .output();
    let _ = child.kill();
}

fn describe(exit: ExitStatus) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = exit.signal() {
            return format!("stopped by signal {signal}");
        }
    }
    exit.code()
        .map_or_else(|| "failed".into(), |code| format!("exit code {code}"))
}

fn file_with(bytes: &[u8]) -> io::Result<File> {
    let mut file = tempfile::tempfile()?;
    file.write_all(bytes)?;
    file.rewind()?;
    Ok(file)
}

/// A file called `-x` would be read as an option, so it becomes `./-x`.
fn as_argument(path: &Path) -> OsString {
    if path.as_os_str().as_encoded_bytes().starts_with(b"-") {
        Path::new(".").join(path).into_os_string()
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
