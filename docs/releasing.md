# Releasing

A tag such as `v1.2.3` starts [the release workflow](../.github/workflows/release.yml). It builds every package and then waits. Nothing is published until someone approves it on GitHub.

## Before the first release

1. In the repository's settings, open **Environments** and create `release`. Turn on **Required reviewers** and add the people who can approve. The workflow stops when this rule is missing.
2. On npm, create the organisation `snowhook`. It holds the packages with the program for each system.
3. On PyPI, open **Publishing** in your account and add a pending publisher: project `snowhook`, owner `eflandlord`, repository `snowhook`, workflow `release.yml`, environment `release`.
4. crates.io and npm accept a new package only with a token. Add `CARGO_REGISTRY_TOKEN` and `NPM_TOKEN` as secrets of the `release` environment.

After the first release, on crates.io and on npm, set up a trusted publisher for each package with the same repository, workflow and environment. Then delete both secrets. From then on, no token is stored anywhere.

## Each release

1. Change the version in these places, and merge the change:
   - `version` in `[workspace.package]` in `Cargo.toml`
   - `version` of `snowhook-core` in the `Cargo.toml` of `crates/snowhook` and `crates/snowhook-auto`
   - the default of `version` in `action/action.yml`
   - `eflandlord/snowhook/action@v...` in `README.md` and `docs/pull-requests.md`
2. For the first release, also remove the note at the top of `README.md`.
3. Tag the merged commit and push the tag:

   ```bash
   git tag v1.2.3
   git push origin v1.2.3
   ```

4. When the packages are built, open the workflow run, look at the list of files, choose **Review deployments**, and approve.

When one of the registries fails, run the failed jobs again. Packages that are already published are skipped. The GitHub release comes last, because the Action downloads from it.
