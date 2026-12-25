#!/usr/bin/env bash
# Checks the pull request or commit that started the workflow. Runs in a checkout of the branch
# whose rules apply.
#
# The title, body and commit message are untrusted. The program reads them from files, so they are
# never part of a command here.
set -euo pipefail

case "$GITHUB_EVENT_NAME" in
  pull_request)
    "$SNOWHOOK_BIN" pr --github-event --format github
    ;;
  push)
    message=$RUNNER_TEMP/snowhook-message
    result=$RUNNER_TEMP/snowhook-result
    git log -1 --format=%B >"$message"
    code=0
    "$SNOWHOOK_BIN" commit-msg "$message" 2>"$result" || code=$?
    cat "$result" >&2
    if [ "$code" = 1 ]; then
      echo "::error title=Commit message::The message of the last commit needs a change. The job summary says what. It is already merged, so this only helps with the next one."
      {
        echo "## Snowhook"
        echo
        sed 's/^/    /' "$result"
      } >>"$GITHUB_STEP_SUMMARY"
    fi
    exit "$code"
    ;;
  merge_group)
    echo "The pull request was already checked before it joined the merge queue."
    ;;
  *)
    echo "::error title=Snowhook::This action runs on pull_request, push and merge_group, not on $GITHUB_EVENT_NAME."
    exit 2
    ;;
esac
