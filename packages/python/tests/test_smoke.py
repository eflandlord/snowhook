"""Follows the README in a new project, with the wheel that is about to be released."""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

WHEEL = os.environ.get("SNOWHOOK_WHEEL")


@pytest.mark.skipif(WHEEL is None, reason="SNOWHOOK_WHEEL is not set")
def test_a_plain_folder_with_the_package_works(tmp_path: Path) -> None:
    uv = shutil.which("uv")
    assert uv is not None and WHEEL is not None
    pip = [uv, "run", "--no-project", "--with", "pip", "--python", sys.executable, "pip"]
    pip += ["install", "-q", "--target", "app", str(Path(WHEEL).resolve())]
    subprocess.run(pip, cwd=tmp_path, check=True)
    code = "import os, snowhook; snowhook.validate_title('x'); os.chdir('app'); "
    code += "assert snowhook.validate_title('feat: add login').passed; print(snowhook.__file__)"
    # A relative path, as some bundled apps use.
    done = subprocess.run(
        [sys.executable, "-S", "-c", code],
        cwd=tmp_path,
        env={**os.environ, "PYTHONPATH": "app"},
        capture_output=True,
        encoding="utf-8",
        check=False,
    )
    assert done.returncode == 0, done.stderr
    assert "app" in Path(done.stdout.strip()).parts


@pytest.mark.skipif(WHEEL is None, reason="SNOWHOOK_WHEEL is not set")
def test_a_new_project_blocks_a_bad_commit(tmp_path: Path) -> None:
    uv = shutil.which("uv")
    assert uv is not None and WHEEL is not None
    # Without the environment that runs this test, so only the project's own copy can be found.
    env = {name: value for name, value in os.environ.items() if name not in ("VIRTUAL_ENV", "CI")}
    folders = env["PATH"].split(os.pathsep)
    own = Path(sys.executable).parent
    env["PATH"] = os.pathsep.join(folder for folder in folders if Path(folder) != own)
    env |= {f"GIT_{who}_NAME": "Test" for who in ("AUTHOR", "COMMITTER")}
    env |= {f"GIT_{who}_EMAIL": "test@example.invalid" for who in ("AUTHOR", "COMMITTER")}

    def run(*command: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            command, cwd=tmp_path, env=env, capture_output=True, encoding="utf-8", check=False
        )

    def succeed(*command: str) -> None:
        done = run(*command)
        assert done.returncode == 0, done.stdout + done.stderr

    succeed("git", "init", "-q")
    succeed(uv, "init", "--bare", "--name", "example", "--python", sys.executable)
    succeed(uv, "add", "--dev", str(Path(WHEEL).resolve()))
    (tmp_path / "snowhook.toml").write_text("[messages]\n", "utf-8")
    succeed(uv, "run", "snowhook", "install")

    commit = ("git", "commit", "--allow-empty", "-m")
    blocked = run(*commit, "Add login")
    assert blocked.returncode != 0
    assert "feat: add login" in blocked.stderr
    succeed(*commit, "feat: add login")
