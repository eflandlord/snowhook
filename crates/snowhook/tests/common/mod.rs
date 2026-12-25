//! A real temporary Git repository, isolated from the machine's Git settings.
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use tempfile::TempDir;

pub const BIN: &str = env!("CARGO_BIN_EXE_snowhook");

pub const OWN_HOOK: &str = "#!/bin/sh\n# my own hook\necho mine\n";

pub struct Repo {
    /// Holds every folder of the test, so sibling folders are deleted with it.
    pub home: TempDir,
    pub root: PathBuf,
}

pub struct Run {
    pub code: i32,
    pub text: String,
}

impl Run {
    #[track_caller]
    pub fn expect(self, code: i32) -> String {
        assert_eq!(
            self.code, code,
            "unexpected exit code. Output:\n{}",
            self.text
        );
        self.text
    }
}

impl From<Output> for Run {
    fn from(output: Output) -> Self {
        Run {
            code: output.status.code().unwrap_or(-1),
            text: format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        }
    }
}

impl Repo {
    pub fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("my repo");
        fs::create_dir(&root).unwrap();
        let repo = Repo { home, root };
        repo.git(&["init", "-q", "-b", "main"]);
        repo
    }

    pub fn with_config(config: &str) -> Self {
        let repo = Self::new();
        repo.write("snowhook.toml", config);
        repo
    }

    pub fn command(&self, program: &str, dir: &Path) -> Command {
        let mut command = Command::new(program);
        for (key, _) in std::env::vars_os() {
            let name = key.to_string_lossy();
            // GIT_ also covers what Git sets for hooks, and GITHUB_ what GitHub sets in CI.
            let prefixes = ["GIT_", "GITHUB_", "SNOWHOOK"];
            if prefixes.iter().any(|prefix| name.starts_with(prefix)) || name == "CI" {
                command.env_remove(&key);
            }
        }
        let global = self.home.path().join("gitconfig");
        if !global.exists() {
            fs::write(
                &global,
                "[user]\nname = Test\nemail = test@example.invalid\n[core]\nautocrlf = false\n[protocol \"file\"]\nallow = always\n",
            )
            .unwrap();
        }
        command
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", global)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("SNOWHOOK_BIN", BIN)
            .env("NO_COLOR", "1")
            .stdin(Stdio::null());
        command
    }

    pub fn git_in(&self, dir: &Path, args: &[&str]) -> Run {
        self.command("git", dir).args(args).output().unwrap().into()
    }

    #[track_caller]
    pub fn git(&self, args: &[&str]) -> String {
        self.git_in(&self.root, args).expect(0).trim().to_owned()
    }

    pub fn snowhook_in(&self, dir: &Path, args: &[&str]) -> Run {
        self.command(BIN, dir).args(args).output().unwrap().into()
    }

    pub fn snowhook(&self, args: &[&str]) -> Run {
        self.snowhook_in(&self.root, args)
    }

    pub fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    pub fn read_path(&self, path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    pub fn read(&self, path: &str) -> String {
        fs::read_to_string(self.root.join(path)).unwrap()
    }

    pub fn exists(&self, path: &str) -> bool {
        self.root.join(path).exists()
    }

    pub fn write_script(&self, path: &str, text: &str) {
        self.write(path, text);
        make_executable(&self.root.join(path));
    }

    /// Stages everything and commits, skipping hooks.
    pub fn commit_all(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&[
            "commit",
            "-q",
            "--no-verify",
            "--allow-empty",
            "-m",
            message,
        ]);
    }
}

pub fn make_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// One command in a hook. `run` is a shell line, so tests work the same on every system.
pub fn shell(hook: &str, name: &str, run: &str, extra: &str) -> String {
    format!(
        "[[hooks.{hook}.commands]]\nname = \"{name}\"\nshell = true\nrun = '''{run}'''\n{extra}\n"
    )
}

/// A config whose only hook always passes.
pub fn passing() -> String {
    shell("pre-commit", "always-passes", "true", "")
}
