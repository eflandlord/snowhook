//! Installs hooks from a build script. Used by the `snowhook-auto` crate.

use std::fs;
use std::path::{Path, PathBuf};

use crate::config::{Config, FILE_NAME};
use crate::error::{Error, Result};
use crate::git::Repo;
use crate::install::{Action, Plan, is_ci};

const PACKAGE: &str = "snowhook-auto";

/// Where the project may be. Cargo does not tell a build script which project it builds for.
pub struct Place {
    /// SNOWHOOK_ROOT, which someone set on purpose.
    pub root: Option<PathBuf>,
    /// The build script's output folder, usually somewhere in the project.
    pub out_dir: Option<PathBuf>,
    /// The folder Cargo was started in, if the shell says so.
    pub current: Option<PathBuf>,
}

impl Place {
    fn from_env() -> Self {
        let path = |name| {
            std::env::var_os(name)
                .filter(|path| !path.is_empty())
                .map(PathBuf::from)
        };
        Place {
            root: path("SNOWHOOK_ROOT"),
            out_dir: path("OUT_DIR"),
            current: path("PWD"),
        }
    }
}

#[derive(Debug, Default)]
pub struct Done {
    /// The config file. After a change to it, the hooks have to be installed again.
    pub config: Option<PathBuf>,
    pub warnings: Vec<String>,
}

/// Installs the hooks of the project being built, unless this is CI or hooks are switched off.
pub fn install_from_env() -> Done {
    if is_ci() || std::env::var_os("SNOWHOOK").is_some_and(|value| value == "0") {
        return Done::default();
    }
    install(&Place::from_env())
}

/// Installs the hooks that are missing. Hooks that are already there stay, and problems become
/// warnings.
pub fn install(place: &Place) -> Done {
    let mut done = Done::default();
    if let Err(error) = try_install(place, &mut done) {
        done.warnings
            .push(format!("no hooks were installed: {error}"));
    }
    done
}

fn try_install(place: &Place, done: &mut Done) -> Result<()> {
    let repo = find_repo(place)?;
    // Also when it does not exist yet, so that Cargo notices when someone adds it.
    done.config = Some(repo.root.join(FILE_NAME));
    let config = Config::load(&repo.root)?.ok_or_else(|| {
        Error::new(format!(
            "there is no {FILE_NAME} in {}. Run `snowhook init`, then `snowhook install`",
            repo.root.display()
        ))
    })?;
    let actions = Plan::new(&repo, &config, &repo.root)?.add()?;
    for (hook, action) in actions {
        if action == Action::Kept {
            done.warnings.push(format!(
                "{hook} already has a hook, so Snowhook does not run for it. Run `snowhook install` to replace it"
            ));
        }
    }
    Ok(())
}

fn find_repo(place: &Place) -> Result<Repo> {
    if let Some(root) = &place.root {
        return Repo::discover_by_folder(root)?
            .ok_or_else(|| Error::new("SNOWHOOK_ROOT is not in a Git repository"));
    }
    for dir in [&place.out_dir, &place.current].into_iter().flatten() {
        // The target folder can be in another repository, such as one for the home folder.
        if let Some(repo) = Repo::discover_by_folder(dir)?.filter(|repo| uses_this(repo, dir)) {
            return Ok(repo);
        }
    }
    Err(Error::new(
        "the target folder is not in the project's repository. Set SNOWHOOK_ROOT to the project's folder, or run `snowhook install`",
    ))
}

/// Whether a manifest around `dir` or a tracked one names this crate. Other files do not count,
/// because the repository may be a home folder that also holds what Cargo downloaded.
fn uses_this(repo: &Repo, dir: &Path) -> bool {
    let names_it = |folder: &Path| {
        let manifest = folder.join("Cargo.toml");
        fs::read_to_string(manifest).is_ok_and(|text| text.contains(PACKAGE))
    };
    let above = dir.ancestors().take_while(|folder| *folder != repo.root);
    above.chain([repo.root.as_path()]).any(names_it) || repo.tracks_file_with("Cargo.toml", PACKAGE)
}
