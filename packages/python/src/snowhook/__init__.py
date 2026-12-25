"""Check pull request titles and bodies with the Snowhook program."""

from __future__ import annotations

import json
import subprocess
from dataclasses import dataclass
from functools import lru_cache
from importlib.metadata import PackageNotFoundError, distribution
from pathlib import Path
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
    return _check(_run(title)["title"])


def validate_pr(title: str, body: str | None) -> PullRequestCheck:
    """Check a pull request title and body. GitHub's API gives None for an empty body."""
    result = _run(title, "--body-file", "-", body=body or "")
    return PullRequestCheck(title=_check(result["title"]), body=_check(result["body"]))


def _run(title: str, *args: str, body: str = "") -> dict[str, Any]:
    command = [_program(), "pr", "--format", "json", f"--title={title}", *args]
    done = subprocess.run(command, input=body.encode(), capture_output=True, check=False)
    # 0 means everything passed and 1 means there are problems. Both print a result.
    if done.returncode not in (0, 1):
        raise SnowhookError(done.stderr.decode(errors="replace").strip())
    result: dict[str, Any] = json.loads(done.stdout)
    return result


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
    for file in files:
        path = Path(str(file.locate()))
        if file.name in ("snowhook", "snowhook.exe") and path.is_file():
            return str(path)
    raise SnowhookError("the snowhook program is missing from this installation")
