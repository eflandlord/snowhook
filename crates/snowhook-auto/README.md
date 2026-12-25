# snowhook-auto

Installs [Snowhook](https://github.com/eflandlord/snowhook)'s Git hooks when someone builds the tests of your Rust project, so nobody has to run `snowhook install`.

```toml
[dev-dependencies]
snowhook-auto = "0.1"
```

The next `cargo test` installs the hooks listed in the `snowhook.toml` at the root of your repository. It also adds hooks that you list there later.

This crate only writes the hook scripts. Everyone still needs the program itself: `cargo install snowhook`. Without it, a hook stops the commit and says how to install it.

## Good to know

- It needs Rust 1.89 or newer.
- It never fails a build because of a hook, and never replaces a hook that is already there. Cargo hides the warnings of dependencies, so run `snowhook doctor` when a hook does not run.
- It does nothing in CI, or when `SNOWHOOK=0` is set.
- A target folder outside the repository works when you run Cargo from inside the repository. If the hooks are still not installed, for example on Windows or when several projects share one target folder, add this to `.cargo/config.toml` in your repository:

  ```toml
  [env]
  SNOWHOOK_ROOT = { value = "", relative = true }
  ```
