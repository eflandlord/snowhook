"""Check pull request titles and bodies with the Snowhook program."""

from __future__ import annotations

import json
import os
import subprocess
from dataclasses import dataclass
from functools import lru_cache
from importlib.metadata import PackageNotFoundError, distribution
from pathlib import Path
from tempfile import TemporaryDirectory
from typing import Any, Literal

__all__ = [
    "Check",
    "Problem",
    "PullRequestCheck",
    "SnowhookError",
    "validate_pr",
    "validate_title",
]


class SnowhookError(Exception):
    """The check could not run, for example because of a mistake in snowhook.toml."""


@dataclass(frozen=True)
class Problem:
    """One thing to fix."""

    rule: str
    """A fixed name for programs, such as "unknown-type"."""
    message: str
    """The explanation for people."""


@dataclass(frozen=True)
class Check:
    """The result for a title or a body."""

    status: Literal["passed", "failed", "skipped"]
    problems: tuple[Problem, ...] = ()
    suggestion: str | None = None
    """The corrected title, when that needs no guessing."""
    reason: str | None = None
    """Why the check was skipped."""

    @property
    def passed(self) -> bool:
        """True unless there is something to fix. A skipped check counts as passed."""
        return self.status != "failed"


@dataclass(frozen=True)
class PullRequestCheck:
    """The results for a title and a body."""

    title: Check
    body: Check

    @property
    def passed(self) -> bool:
        return self.title.passed and self.body.passed


def validate_title(title: str) -> Check:
    """Check a pull request title.

    The rules come from the snowhook.toml of the current folder's repository, or are the default
    rules when there is none.
    """
    return _check(_run(title, "")["title"])


def validate_pr(title: str, body: str | None) -> PullRequestCheck:
    """Check a pull request title and body. GitHub's API gives None for an empty body."""
    result = _run(title, body or "")
    return PullRequestCheck(title=_check(result["title"]), body=_check(result["body"]))


def _run(title: str, body: str) -> dict[str, Any]:
    # In a file, because a command line has a limited length and cannot hold every character.
    event = {"pull_request": {"title": _valid(title), "body": _valid(body)}}
    command = [_program(), "pr", "--format", "json", "--github-event"]
    try:
        with TemporaryDirectory(prefix="snowhook-") as folder:
            file = Path(folder, "event.json")
            file.write_text(json.dumps(event), "utf-8")
            env = {**os.environ, "GITHUB_EVENT_PATH": str(file)}
            done = subprocess.run(command, env=env, capture_output=True, check=False)
    except OSError as error:
        raise SnowhookError(f"the snowhook program cannot start: {error}") from error
    # 0 means everything passed and 1 means there are problems. Both print a result.
    if done.returncode not in (0, 1):
        raise SnowhookError(done.stderr.decode(errors="replace").strip())
    result: dict[str, Any] = json.loads(done.stdout)
    return result


def _valid(text: str) -> str:
    """Replace halves of characters, which Python allows in text but files do not."""
    return text.encode("utf-8", "replace").decode("utf-8")


def _check(part: dict[str, Any]) -> Check:
    return Check(
        status=part["status"],
        problems=tuple(Problem(item["rule"], item["message"]) for item in part["problems"]),
        suggestion=part["suggestion"],
        reason=part.get("reason"),
    )


@lru_cache(maxsize=1)
def _program() -> str:
    """Find the program that was installed with this package, wherever pip or uv put it."""
    try:
        files = distribution("snowhook").files or []
    except PackageNotFoundError:
        files = []
    names = ("snowhook", "snowhook.exe")
    paths = [Path(str(file.locate())) for file in files if file.name in names]
    # `pip install --target` moves the program here without updating its list of files.
    paths += [Path(__file__).parent.parent / "bin" / name for name in names]
    for path in paths:
        if path.is_file():
            return str(path.resolve())
    raise SnowhookError("the snowhook program is missing from this installation")
