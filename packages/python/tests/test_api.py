from __future__ import annotations

import subprocess
from pathlib import Path

import pytest

import snowhook
from snowhook import Check, Problem, SnowhookError, validate_pr, validate_title


@pytest.fixture(autouse=True)
def repository(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    subprocess.run(["git", "init", "-q", tmp_path], check=True)
    monkeypatch.chdir(tmp_path)
    return tmp_path


def test_a_good_title_passes_without_a_config() -> None:
    assert validate_title("feat: add login") == Check(status="passed")
    assert validate_title("feat: add login").passed


def test_a_bad_title_is_explained_and_corrected() -> None:
    check = validate_title("feature: add login")
    assert not check.passed
    assert check.status == "failed"
    assert check.suggestion == "feat: add login"
    assert [problem.rule for problem in check.problems] == ["unknown-type"]
    assert isinstance(check.problems[0], Problem)
    assert "feature" in check.problems[0].message


@pytest.mark.parametrize(
    "title", ["", "--help", "-", "feat: $(touch pwned) `touch pwned`", "feat: 'q' \"q\" ünï 🎉"]
)
def test_a_title_is_only_ever_text(title: str, repository: Path) -> None:
    assert validate_title(title).passed == title.startswith("feat")
    assert not (repository / "pwned").exists()


def test_odd_text_is_checked_like_any_other() -> None:
    assert not validate_title("add\0login").passed
    assert validate_title("feat: add \ud83d").passed
    assert validate_pr("feat: add login", "\ud83d").passed
    assert not validate_title("feat: " + "x" * 2_000_000).passed


def test_a_program_that_cannot_start_raises(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    monkeypatch.setattr(snowhook, "_program", lambda: str(tmp_path / "missing"))
    with pytest.raises(SnowhookError, match="cannot start"):
        validate_title("feat: add login")


def test_the_body_is_not_checked_unless_the_config_says_so() -> None:
    result = validate_pr("feat: add login", "")
    assert result.passed
    assert result.body.status == "skipped"
    assert result.body.reason is not None and "[pr.body]" in result.body.reason


def test_a_body_is_checked_against_the_config(repository: Path) -> None:
    (repository / "snowhook.toml").write_text(
        '[pr.body]\nenabled = true\nrequired_sections = ["Résumé"]\n', "utf-8"
    )
    result = validate_pr("feat: add login", "Hello")
    assert (result.passed, result.title.passed, result.body.passed) == (False, True, False)
    assert [problem.rule for problem in result.body.problems] == ["missing-section"]
    assert validate_pr("feat: add login", "## Résumé\r\nAjoute la connexion 🎉\r\n").passed
    assert not validate_pr("feat: add login", None).passed
    assert not validate_pr("Add login", "## Résumé\nx").passed


def test_a_large_body_works(repository: Path) -> None:
    (repository / "snowhook.toml").write_text("[pr.body]\nenabled = true\n", "utf-8")
    assert validate_pr("feat: add login", "word " * 50_000).passed


def test_a_config_mistake_raises(repository: Path) -> None:
    (repository / "snowhook.toml").write_text("[mesages]\n", "utf-8")
    with pytest.raises(SnowhookError, match=r"snowhook\.toml:1"):
        validate_title("feat: add login")


def test_everything_public_is_exported() -> None:
    assert set(snowhook.__all__) >= {"validate_title", "validate_pr", "SnowhookError"}
