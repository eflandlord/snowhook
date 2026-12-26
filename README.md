# Snowhook

A fast Git hooks manager built in Rust, for Rust, Python and TypeScript or JavaScript projects. It runs your checks before a commit or a push, and it holds commit messages and pull requests to one set of rules.

- One `snowhook.toml` holds every hook and rule.
- Commit messages, pull request titles and pull request bodies are checked. Each problem is explained, with a corrected title when Snowhook can work one out.
- An existing hook is never replaced without a backup. Snowhook never stashes, resets or stages your files.
- The same program comes from Cargo, PyPI or npm. Python and JavaScript projects need no Rust.

> [!NOTE]
> The first release is not out yet, so the install commands below do not work yet. Until then, use `cargo install --git https://github.com/eflandlord/snowhook snowhook`.

## Set it up

### Rust

```bash
cargo install snowhook
snowhook init
snowhook install
```

Each person who clones the repository runs `cargo install snowhook` and `snowhook install` once. To install the hooks during `cargo test` instead, add [snowhook-auto](crates/snowhook-auto/README.md).

### Python

```bash
uv add --dev snowhook
uv run snowhook init
uv run snowhook install
```

Python packages cannot run a step after they are installed. Each person who clones the repository runs `uv run snowhook install` once.

### JavaScript and TypeScript

```bash
npm install -D snowhook
npx snowhook init
npm pkg set scripts.prepare="snowhook install"
npm run prepare
```

From then on, `npm install` sets up the hooks for everyone who clones the repository. pnpm works the same way.

`npm pkg set` replaces a `prepare` script that you already have. In that case, add `&& snowhook install` to the end of yours instead.

`npm ci --omit=dev` leaves Snowhook out but still runs `prepare`, which then fails. If you install that way, such as in a Docker image, use `snowhook install || true` as the script.

### See it work

`snowhook init` writes a `snowhook.toml` with the tools your project already uses, and turns on the commit message check. Try a message that breaks the rules:

```console
$ git commit --allow-empty -m "Add login"
snowhook: the commit message needs a change:
  - it must start with a type and a colon, such as `feat: `
Try this instead:
  feat: add login
```

Commit `snowhook.toml`, so that everyone gets the same hooks.

## Choose what runs

```toml
[hooks.pre-commit]
parallel = true

[[hooks.pre-commit.commands]]
name = "rustfmt"
run = "cargo fmt --all -- --check"
glob = "**/*.rs"

[[hooks.pre-commit.commands]]
name = "eslint"
run = "npx eslint {staged_files}"
glob = "**/*.{js,ts,tsx}"

[[hooks.pre-push.commands]]
name = "tests"
run = "cargo test"

[messages]
types = ["feat", "fix", "docs", "refactor", "perf", "test", "build", "ci", "chore", "revert"]
```

A command is skipped when no changed file matches its `glob`. A `*` stays in one folder, so `*.rs` finds only files in the root and `**/*.rs` finds them everywhere.

After you add a hook, run `snowhook install` again. Changes to the commands of a hook need nothing. A hook that you take out of `snowhook.toml` stays installed and only says that it was skipped, because another branch may still need it. `snowhook uninstall` removes every hook.

[Configuration](docs/configuration.md) lists every setting.

## Check pull requests

Add `.github/workflows/pull-request.yml`:

```yaml
name: Pull request

on:
  pull_request:
    types: [opened, edited, reopened, synchronize]
  merge_group:

permissions:
  contents: read

jobs:
  snowhook:
    name: Title and body
    runs-on: ubuntu-latest
    steps:
      - uses: eflandlord/snowhook/action@v0.1.0
```

The title is checked against `[messages]`. To check the body too, add this to `snowhook.toml`:

```toml
[pr.body]
enabled = true
required_sections = ["Summary", "Testing"]
```

A bad title or body fails the check, and the pull request shows what to change. The rules come from the branch that the pull request merges into, so the check follows a change to `snowhook.toml` once that change is merged.

[Pull requests on GitHub](docs/pull-requests.md) explains how to block a merge on this check, and which squash merge settings keep the checked title.

## Commands

| Command | What it does |
|---|---|
| `snowhook init` | Writes a starter `snowhook.toml` |
| `snowhook install` | Installs the hooks. `--force` backs up and replaces hooks that are already there |
| `snowhook uninstall` | Removes Snowhook's hooks and restores the backups |
| `snowhook run pre-commit` | Runs a hook by hand. `--all-files` checks every tracked file |
| `snowhook commit-msg <file>` | Checks a commit message |
| `snowhook pr --title "feat: add login"` | Checks a pull request title. `--body-file <file>` checks a body |
| `snowhook doctor` | Finds out why hooks do not run, and says how to fix it |
| `snowhook migrate` | Shows how to move a project from Husky or cargo-husky. `--write` does it |

The exit code is 0 when everything passed, 1 when a check failed, and 2 for a mistake in the command or the config.

To skip the hooks once, use `SNOWHOOK=0 git commit`.

## Move from Husky

This works for Husky 5 to 9.

1. Run `snowhook migrate`, and read what it would change.
2. Run `snowhook migrate --write`. It writes `snowhook.toml`, takes Husky out of `package.json`, and makes your `prepare` script run `snowhook install`.
3. Run the command that it prints, such as `npm install -D snowhook`, and then `npx snowhook install`.

Your scripts in `.husky` stay where they are, and the new config calls them. In scripts from Husky 5 to 8, `migrate` removes the line that loads `husky.sh`, because only Husky creates that file.

Husky changes the Git setting `core.hooksPath` in every clone. `snowhook install` removes it once `package.json` no longer lists Husky, so your teammates only have to install the dependencies again.

Some things work differently:

- To skip the hooks, use `SNOWHOOK=0` in place of `HUSKY=0`.
- Snowhook does not run `~/.config/husky/init.sh` or `~/.huskyrc`.
- A script cannot ask questions in the terminal, so `exec < /dev/tty` fails.
- A `pre-commit` hook that stages files needs `stages_files = true`. `migrate` adds it when a script uses a tool such as `lint-staged`, or `git add`.

## Move from cargo-husky

1. Run `snowhook migrate`, and read what it would change. Snowhook asks Cargo which packages use cargo-husky, so `cargo` must be installed.
2. Run `snowhook migrate --write`. It writes `snowhook.toml` and removes `cargo-husky` from `Cargo.toml`.
3. Run `snowhook install --force`. It backs up the hooks from cargo-husky.

Scripts in `.cargo-husky/hooks` stay where they are, and the new config calls them.

## Use it from Python or TypeScript

The Python package has [`validate_title` and `validate_pr`](packages/python/README.md). The npm package has [types and a JSON Schema for the config](packages/npm/snowhook/README.md).

## Work on Snowhook

`cargo test --workspace` runs the Rust tests. To use Snowhook's hooks on this repository, run this once:

```bash
cargo install --locked --path crates/snowhook
snowhook install
```

The hooks for the Python and npm packages need [uv](https://docs.astral.sh/uv/) and `npm ci` in `packages/npm`. They run only when you change those packages.

[Releasing](docs/releasing.md) describes how a new version is published.

Snowhook is available under the [Apache License 2.0](LICENSE).
