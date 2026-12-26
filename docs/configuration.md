# Configuration

Snowhook reads `snowhook.toml` in the root of the repository. An unknown setting is an error that names the line and the closest known setting.

For completion in editors with a TOML extension, put this in the first line when the npm package is installed:

```toml
#:schema ./node_modules/snowhook/schema.json
```

## `[hooks.<name>]`

`<name>` is the name of a Git hook on the client, such as `pre-commit`, `commit-msg` or `pre-push`.

| Setting | Default | Meaning |
|---|---|---|
| `parallel` | `false` | Runs the commands at the same time. Otherwise they run in order and stop at the first failure |

## `[[hooks.<name>.commands]]`

| Setting | Default | Meaning |
|---|---|---|
| `name` | required | The name in the summary |
| `run` | required | The program and its arguments |
| `glob` | every file | A pattern or a list of patterns. The command runs only when a file that matches changed. `*` stays in one folder, so use `**/*.rs` for every folder. Do not start a pattern with `/` or `./` |
| `exclude` | none | A pattern or a list of patterns for files to leave out |
| `cwd` | the root | The folder to run in, relative to the root. Patterns and file names are then relative to this folder, and the command runs only when a file in it changed |
| `env` | none | Extra environment variables, such as `{ RUST_LOG = "debug" }` |
| `shell` | `false` | Runs the line with `sh`, on Windows too. It allows pipes and variables |
| `stages_files` | `false` | Lets a `pre-commit` command change what is staged, as `lint-staged` does |

`run` can contain two placeholders, each as a separate word:

- `{staged_files}` becomes the changed files that match, each as its own argument. Symbolic links are left out, because many tools refuse them. Spaces and special characters in names are safe. When there are too many files for one command line, the command runs several times.
- `{hook_args}` becomes the arguments that Git gives the hook.

### Which files count

| Hook | Files |
|---|---|
| `pre-commit`, `pre-merge-commit`, `prepare-commit-msg`, `commit-msg` and `pre-applypatch` | The staged files |
| `pre-push` | The files in the commits that are pushed |
| `post-commit` | The files in the new commit |
| `post-merge` and `post-checkout` | The files that differ between the old commit and the new one |
| Every other hook | Every tracked file |
| Any hook with `snowhook run <hook> --all-files` | Every tracked file |

A deleted file lets a command run, but it is never passed as `{staged_files}`.

### Where programs are found

A command looks for its program in `node_modules/.bin` and `.venv` first, from its folder up to the root, and then on your `PATH`. So the project's own version of a tool is used, also when you commit from an editor.

### What a command sees

Commands read the files on disk. When a file is only partly staged, Snowhook names it in a warning, because the check then also covers the part that you do not commit.

When a `pre-commit` command changes files, the hook fails and lists them. Look at the changes, stage them, and commit again. Snowhook never stages anything itself.

The hook also fails when a command stages or unstages files, because you would commit something you have not seen. Look at it with `git diff --cached`, and commit again. For a tool that you trust to do this, set `stages_files = true`:

```toml
[[hooks.pre-commit.commands]]
name = "lint-staged"
run = "npx lint-staged"
stages_files = true
```

The permission covers only that command. With `parallel = true` it covers the whole hook, because Snowhook cannot tell which command changed a file.

## `[messages]`

These rules apply to commit messages and pull request titles. When this section exists, `snowhook install` adds a `commit-msg` hook. An empty section uses the defaults.

| Setting | Default | Meaning |
|---|---|---|
| `types` | `feat`, `fix`, `docs`, `refactor`, `perf`, `test`, `build`, `ci`, `chore`, `revert` | The types that are allowed |
| `scopes` | `[]` | The scopes that are allowed. Empty allows any scope |
| `require_scope` | `false` | Requires a scope, such as `feat(api): ` |
| `max_length` | `72` | The most characters in the first line. One or more ` (#123)` at the end do not count |
| `forbid_capital` | `false` | Rejects a description that starts with a capital letter. Words such as `API` pass |
| `forbid_full_stop` | `false` | Rejects a description that ends with a full stop |

A message has the form `type(scope): description`, following [Conventional Commits](https://www.conventionalcommits.org/). A `!` before the colon marks a breaking change.

Merge, revert, `fixup!` and `squash!` commits pass locally. A pull request title cannot start with `fixup!` or `squash!`.

## `[pr.body]`

These rules apply to the body of a pull request. `snowhook pr` and the GitHub Action use them.

| Setting | Default | Meaning |
|---|---|---|
| `enabled` | `false` | Checks the body |
| `required_sections` | `[]` | Headings that must be there, with text of their own below them |
| `require_issue` | `false` | Requires a link that closes an issue, such as `Closes #123`, `Fixes owner/repo#123` or a full URL |
| `require_checked` | `[]` | The labels of checkboxes that must be ticked |
| `require_breaking_details` | `false` | When the title has a `!`, requires a `Breaking changes` section or a `BREAKING CHANGE:` note |
| `ignore_authors` | `[]` | Accounts whose bodies are not checked, such as `dependabot[bot]`. Their titles still are |

Comments and unchanged text from the pull request template do not count as content. This includes a list in the template from which people delete what does not apply: the lines that stay are unchanged, so ask for a sentence or use `require_checked`. Headings, checkboxes and links inside code blocks are ignored.

## Environment variables

| Variable | Meaning |
|---|---|
| `SNOWHOOK=0` | Skips every hook |
| `SNOWHOOK_BIN` | The program that the hooks use. Without it, they look in `node_modules/.bin`, `.venv` and `PATH`, in that order |
| `CI` | When it is set, `snowhook install` does nothing unless you add `--force` |
