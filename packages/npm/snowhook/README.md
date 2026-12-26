# Snowhook

A fast Git hooks manager that also checks commit messages, pull request titles and pull request bodies. This package contains the `snowhook` program, so no Rust toolchain is needed.

```bash
npm install -D snowhook
npx snowhook init
npm pkg set scripts.prepare="snowhook install"
npm run prepare
```

From then on, `npm install` sets up the hooks for everyone who clones the repository.

`npm pkg set` replaces a `prepare` script that you already have. In that case, add `&& snowhook install` to the end of yours instead.

`npm ci --omit=dev` leaves Snowhook out but still runs `prepare`, which then fails. If you install that way, such as in a Docker image, use `snowhook install || true` as the script.

`init` writes a `snowhook.toml` with the tools your project already uses. It can look like this:

```toml
#:schema ./node_modules/snowhook/schema.json

[messages]

[[hooks.pre-commit.commands]]
name = "eslint"
run = "npx eslint {staged_files}"
glob = "**/*.{js,ts,tsx}"
```

The first line gives editors with a TOML extension completion and checks. For scripts that write the config, the package has the TypeScript type `Config`:

```ts
import type { Config } from "snowhook";
```

The full documentation is at <https://github.com/eflandlord/snowhook>.
