# Releasing

Releases run only from GitHub Actions. Nothing is published from a local
machine.

## Pipeline

On every push to `main`, `.github/workflows/release.yml` runs:

1. `checks` — `cargo fmt`, `cargo clippy`, `cargo test --workspace`,
   `cargo deny check`, and `bash scripts/rust-license-files.sh check`.
2. `release-pr` — opens or updates the release PR.
3. `release-first` or `release-trusted` — publishes only when the latest commit
   belongs to a merged `release-plz-*` PR (`release_always = false`).

Merging the release PR moves the new version into `Cargo.toml`; the following
push publishes it.

## Required secrets and settings

| Name | Kind | Purpose |
| --- | --- | --- |
| `RELEASE_PLZ_TOKEN` | secret (PAT or GitHub App token) | Creates the release PR so `ci.yml` runs on it. The default `GITHUB_TOKEN` cannot trigger workflows. Needs `contents: write` and `pull-requests: write`. |
| `CARGO_REGISTRY_TOKEN` | secret | **Not stored** after the first publish. Re-add it temporarily only to create a brand-new crate; remove it again afterwards. |
| `LARDER_FIRST_PUBLISH` | repository variable | `false` in normal operation. Set it to `true` only for the first publish of a new crate, then set it back to `false`. |
| Trusted publishing | crates.io, per crate | Configured for all crates: repository `hushink/larder`, workflow `release.yml`, no environment. |

Also enable **Settings → Actions → General → Allow GitHub Actions to create and
approve pull requests**.

## Merge strategy

**Use a merge commit for every `release-plz-*` PR.** `release_always = false`
finds the release PR through the merged commit's branch association; squash or
rebase merges break that association and the release step is skipped.

## First publish

crates.io does not allow trusted publishing for crates that do not exist yet, so
the first publish uses a registry token. It still goes through CI and a merged
PR:

1. Set the repository variable `LARDER_FIRST_PUBLISH` to `true`.
2. Add the `CARGO_REGISTRY_TOKEN` secret (crates.io API token with publish scope).
3. Open a PR from a branch named `release-plz-first-publish` (any small change,
   for example this document). The `release-plz-` prefix marks it as a release
   PR.
4. Wait for `ci.yml` and the release workflow's `checks` job to pass, then merge
   with a **merge commit**.
5. `release-first` publishes every crate in dependency order using the token.
6. Set `LARDER_FIRST_PUBLISH` to `false` (or delete it). Later releases use OIDC
   trusted publishing and never see a registry token.

If a crate already exists on crates.io, remove it from the release or the run
fails on that crate.

crates.io rate-limits new-crate publishes and may answer with HTTP 429 even
when only part of the workspace was published. Wait until the time given in the
error, then rerun only the failed release job; release-plz skips versions that
are already on crates.io. This happened for 0.1.0: the seven crates needed
three attempts.

First publish for 0.1.0 completed on 2026-11-29. All seven crates have trusted
publishing configured; keep this section for future crates.

## Regular releases

1. Commit changes with conventional commit messages.
2. `release-plz` opens or updates a `release-plz-*` PR with version bumps and
   changelog entries.
3. Wait for CI on the PR, then merge with a **merge commit**.
4. `release-trusted` publishes with `id-token: write` and no registry token.

## Notes

- All crates share one version (`version_group = "larder"` in `release-plz.toml`).
- `cargo-semver-checks` runs for every release PR; API breakage forces a major
  bump.
- Do not add a canceling concurrency group to the release jobs.
- The release-plz action is pinned by commit SHA; keep it pinned when updating.
