# Contribution workflow

[中文](workflow.zh-CN.md) · [Contributing](../../CONTRIBUTING.md)

`main` is the only long-lived branch. Every change reaches it through a pull request from a short-lived branch, and releases are cut from it. Existing public commits remain unchanged, including the history of the former `develop` branch. This workflow applies to new changes, not retroactive reconstruction of earlier history.

## Branches and pull requests

| Branch | Start from | Pull request into | Purpose |
| --- | --- | --- | --- |
| `feature/<name>` | `main` | `main` | New capabilities |
| `fix/<name>` | `main` | `main` | Corrections, including urgent ones |
| `docs/<name>` | `main` | `main` | Documentation only |
| `chore/<name>` | `main` | `main` | Maintenance, tests, CI, and build changes |
| `release/next` | created by **Prepare release** | `main` | The release candidate; merging it publishes the release |

Use `<issue>-<description>` for the name, such as `fix/154-vt100-dimensions`. Do not push changes directly to `main`. Do not force-push or delete it. A branch name is a routing convention, not proof of where its code originated: review the diff and ancestry as well.

Two routes are reserved for repository automation: same-repository PRs authored by `dependabot[bot]` may use `dependabot/` branches, and only a same-repository `release/next` branch may carry a release candidate. All checks and review still apply. See [dependency maintenance](supply-chain.md).

For ordinary work:

```sh
git fetch origin
git switch -c fix/123-short-description origin/main
# Edit and run focused tests.
git add <explicit-paths>
git commit
# Pushing requires maintainer authorization; fork contributors use their own remote.
git push -u origin fix/123-short-description
gh pr create --base main
```

Write commit subjects and bodies in English. Use Conventional Commits: `type: description` or `type(scope): description`, such as `feat: add model switching` or `fix(cli): handle missing credentials`. Types are `feat`, `fix`, `perf`, `refactor`, `docs`, `test`, `style`, `chore`, `ci`, `build`, and `revert`. No custom `Type:` trailer is required. Choose the type by the change, not by the branch name. Mark incompatible changes with `!` or `BREAKING CHANGE:` and explain migration. See [versioning](versioning.md).

## Preserve change identity when merging

Use **merge commits**, not squash or rebase merges. Original commits keep their identity; release change classification reads them and excludes merge commits. `Cargo.toml` determines the formal version.

The pull request title and body become the default merge subject and body. Therefore:

- Give the pull request an English Conventional Commit title describing the actual change; write the body in English.
- Describe the change, evidence, and unverified parts. No custom trailer is needed.
- Do not replace the prepared merge message with GitHub's generic non-conventional subject.
- Merge only after required checks pass and the branch is current with `main`. Local branch-sync merges follow the same subject convention, normally `chore: ...`.

The `workflow` check validates branch routing, pull request merge-message defaults, and every incoming commit. It checks the subject format and rejects Chinese subjects. It does not judge prose quality or decide whether a change deserves `feat` versus `fix`; that remains a review responsibility. It checks the real PR head, not GitHub's temporary test merge. Post-push checks also inspect the actual merge message.

## Protected branch

`main` requires a pull request, resolved review conversations, an up-to-date branch, and successful required checks (`workflow`, `check`, `frontend`, `msrv`, `security`). Administrators are included; force pushes and branch deletion are disabled. With one maintainer, no second-person approval is required: this is an explicit limitation, not independent review. The maintainer must still inspect the diff and evidence before merging. Do not bypass protections when a check fails; investigate it.

`platform`, the macOS check, is normally required too. Since 2026-12-24 it is not, because GitHub is short of hosted macOS runners and many jobs are dropped before they start. This is temporary: it becomes a required check again once runners are available. Until then it still runs on every pull request and on `main`:

- A `platform` that ran and failed is a real failure. Fix it before merging.
- A `platform` that never got a runner does not hold up an ordinary pull request.
- After a merge, `main` must still pass all six checks.
- All six must pass before a release pull request is merged. GitHub does not enforce this for `platform`, so check it yourself.

A job that waits about 15 minutes for a runner is cancelled, and its run fails. The [rerun workflow](../../.github/workflows/rerun.yml) then asks for it again, up to 12 times, for **CI** and **Release**. It acts only when a missing runner is the sole reason for the failure and the run is still current. It leaves real failures, superseded runs, and outdated commits alone.

GitHub branch protection and merge settings live on GitHub, not in a clone. A fork or a new repository must configure them separately. CI files and this document alone do not activate protection.

## Releases

The maintainer decides when to release and approves it by merging the release PR into `main`; preparation alone is not publication. `Cargo.toml` owns the version and [CHANGELOG.md](../../CHANGELOG.md) records notable changes. Never publish merely because checks passed.

1. Raise the minimum Rust version if it has fallen behind (see [versioning](versioning.md)), through an ordinary PR.
2. Run **Prepare release** on `main`. It computes the next version from the commits since the last release and opens or refreshes the `release/next` PR, which changes the version and Changelog.
3. If `main` advances before you merge, run **Prepare release** again to refresh the candidate.
4. After all six checks pass, including `platform`, and the release scope is approved, merge the release PR. The **Release** workflow builds, signs, tags, and publishes that exact merge commit.

An urgent fix takes the same path: a `fix/` PR into `main`, then a release. There is no second line to synchronize. See [release preparation](release-preparation.md) and [publication and recovery](release-publication.md).

Never rewrite already-published history merely to make earlier work look as though it followed this workflow.
