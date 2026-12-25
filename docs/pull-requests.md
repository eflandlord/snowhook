# Pull requests on GitHub

This page assumes the workflow from the [README](../README.md#check-pull-requests).

## Block the merge when the check fails

1. Open a pull request, so that the check runs once.
2. In the repository's settings, open **Rules**, then **Rulesets**, and add a branch ruleset for the default branch.
3. Turn on **Require status checks to pass**, and add `Title and body`.
4. If you use a merge queue, keep `merge_group` in the workflow. Without it, the queue waits forever for the check.

Three things can still get past a required check:

- A pull request can change the workflow file itself, because GitHub runs the version from the pull request. Require a review from the owner of `.github/` with a `CODEOWNERS` file, or use an organisation ruleset with a required workflow.
- GitHub stores the result with the last commit, not with the pull request. Two pull requests from the same branch share it.
- Running an old check again uses the title from that time. Edit the pull request to check the current title.

## Keep the checked title when you squash

With GitHub's default settings, a squash merge can use the message of a single commit, which this check never saw. In the repository's settings, under **General** and **Pull Requests**, choose a default commit message for squash merging:

- **Pull request title and description** keeps the checked body in the Git history.
- **Pull request title** keeps the history short.

The person who merges can still edit both. `snowhook doctor` tells you when these settings do not fit. It needs GitHub's `gh` program, and never changes the settings.

## Check the message after a merge

This workflow checks the final message on the default branch. It runs after the merge, so it cannot block anything and never rewrites history. It fails the run, and the message shows up for the next time.

```yaml
name: Merged message

on:
  push:
    branches: [main]

permissions:
  contents: read

jobs:
  snowhook:
    name: Commit message
    runs-on: ubuntu-latest
    steps:
      - uses: eflandlord/snowhook/action@v0.1.0
```

## Settings of the Action

| Input | Default | Meaning |
|---|---|---|
| `version` | the version of the Action | The Snowhook version to download |
| `program` | none | The full path of a `snowhook` program to use instead of a download |

The Action runs on Linux, macOS and Windows, on x64 and ARM64. It needs `bash`, `curl` and `tar`, which GitHub's runners have. It verifies the checksum of the download.

It only needs `contents: read`. The rules and the pull request template come from the base branch, and the title and body are never part of a shell command. The Action refuses `pull_request_target`.
