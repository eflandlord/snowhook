# Releasing

A tag such as `v1.2.3` starts [the release workflow](../.github/workflows/release.yml). It builds every package and then waits. Nothing is published until someone approves it on GitHub.

## Before the first release

1. In the repository's settings, open **Environments** and create `release`. Turn on **Required reviewers** and add the people who can approve. The workflow stops when this rule is missing. Under **Deployment branches and tags**, allow only tags that match `v*`.
2. On npm, create the organisation `snowhook`. It holds the packages with the program for each system.
3. On PyPI, open **Publishing** in your account and add a pending publisher: project `snowhook`, owner `eflandlord`, repository `snowhook`, workflow `release.yml`, environment `release`.
4. crates.io and npm accept a new package only with a token. Create both with a short expiry date, and add them as secrets of the `release` environment:
   - `CARGO_REGISTRY_TOKEN`, from crates.io, with the scope `publish-new` and the crate pattern `snowhook*`
   - `NPM_TOKEN`, a granular access token from npm, with read and write access to all packages and with **Bypass two-factor authentication**

After the first release, delete both secrets and revoke the tokens. On crates.io, set up a trusted publisher for each crate with the same repository, workflow and environment. On npm, do this for each package shortly before the second release, and allow `npm publish`: npm removes a trusted publisher that is not used within two days. From then on, no token is stored anywhere.

## Each release

1. Change the version in these places, and merge the change:
   - `version` in `[workspace.package]` in `Cargo.toml`
   - `version` of `snowhook-core` in the `Cargo.toml` of `crates/snowhook` and `crates/snowhook-auto`
   - `Cargo.lock`, which `cargo check` updates
   - `snowhook-auto = "..."` in `crates/snowhook-auto/README.md`, when the first two numbers change
   - the default of `version` in `action/action.yml`
   - `eflandlord/snowhook/action@v...` in `README.md` and `docs/pull-requests.md`
2. For the first release, also remove the note at the top of `README.md`.
3. Tag the merged commit and push the tag. A version such as `1.2.3-rc.1` is refused, because npm would give it to everybody:

   ```bash
   git tag v1.2.3
   git push origin v1.2.3
   ```

4. When the packages are built, open the workflow run, look at the list of files, choose **Review deployments**, and approve.

When one of the registries fails, run the failed jobs again. Packages that are already published are skipped. The GitHub release comes last, because the Action downloads from it.
