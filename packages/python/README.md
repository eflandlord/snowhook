# Snowhook

A fast Git hooks manager that also checks commit messages, pull request titles and pull request bodies. This package contains the `snowhook` program, so no Rust toolchain is needed.

```bash
uv add --dev snowhook
uv run snowhook init
uv run snowhook install
```

`init` writes a `snowhook.toml` with the tools your project already uses.

Python packages cannot run a step after they are installed, so each person who clones the repository runs `uv run snowhook install` once.

## Use it from Python

```python
from snowhook import validate_pr, validate_title

title = validate_title("Add login")
title.passed  # False
title.suggestion  # "feat: add login"

pull_request = validate_pr("feat: add login", "## Summary\nAdds a login page")
pull_request.passed
pull_request.body.problems
```

Both functions use the `snowhook.toml` of the current folder's repository, or the default rules when there is none. They raise `SnowhookError` when the config has a mistake.

The full documentation is at <https://github.com/eflandlord/snowhook>.
