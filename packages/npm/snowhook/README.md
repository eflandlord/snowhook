# Snowhook

A fast Git hooks manager that also checks commit messages, pull request titles and pull request bodies. This package contains the `snowhook` program, so no Rust toolchain is needed.

```bash
npm install -D snowhook
npm pkg set scripts.prepare="snowhook install"
```

Write a `snowhook.toml` in the root of the repository:

```toml
#:schema ./node_modules/snowhook/schema.json

[messages]

[[hooks.pre-commit.commands]]
name = "eslint"
run = "npx eslint {staged_files}"
glob = "**/*.{js,ts,tsx}"
```

Then run `npm run prepare`. From then on, `npm install` sets up the hooks for everyone who clones the repository.

The first line gives editors with a TOML extension completion and checks. For scripts that write the config, the package has the TypeScript type `Config`:

```ts
import type { Config } from "snowhook";
```

The full documentation is at <https://github.com/eflandlord/snowhook>.
