# Preparing a release

[简体中文](release-preparation.zh-CN.md) · [Version policy](versioning.md)

Preparation proposes a release; it does not create a tag, publish a GitHub
Release, or upload to a package registry. It runs only when a maintainer
dispatches **Prepare release** on `main`; merges do not start it. The repository
variable `RELEASE_AUTOMATION_ENABLED` gates publication, not preparation, so a
candidate can be prepared and given a [signing preview](release-publication.md)
before publication is enabled. Do not merge that candidate until rollout is complete.

## Normal path

1. Merge reviewed changes into `main` using the normal protected-branch flow.
2. When ready to release, dispatch **Prepare release** on `main`. It computes a
   candidate from that immutable source commit and opens or refreshes
   `release/next` targeting `main`.
3. Review the proposed version, change notes, compatibility/migration guidance,
   and CI. GitHub may require approval before repository-bot PR checks run. All six
   checks must pass, including `platform`, which GitHub does not enforce for now.
4. Merge the release PR only when ready to publish. Never enable automatic merge
   on this PR. The publication pipeline, rather than this preparer, owns the
   approved merge commit's tag and artifacts.
5. After it is published, set `version` in the download example of both
   [installation guides](../guides/installation.md#download-and-verify-a-release)
   to the new version.

The workflow requires the repository setting that allows Actions to create PRs.
It uses the short-lived repository token, with contents and pull-request write
permissions; no personal access token is stored as a secret. It never writes
straight to `main`, force-pushes, or bypasses its required checks.

## Version and change notes

Only stable `X.Y.Z` releases are automatically prepared. Prerelease channels need
an explicit future policy; development build identifiers remain supported.
The first proposal uses Cargo's selected version. After a published release,
`feat` suggests a minor increment, `fix`/`perf`/`revert` a patch, and an incompatible
change a major increment (minor before 1.0). The highest applicable increment wins.
Maintenance alone does not request a release.

To override the proposal, change the Cargo package version on `main`
through a normal reviewed PR. It must be above the last published stable version.
Provide reviewable notes under `## [Unreleased]` in `CHANGELOG.md`; an explicit
version override does not manufacture notes for a maintenance-only release.

The preparer synchronizes Cargo, its local lockfile entries, and the Changelog.
Locked dependency versions are retained. Notes written under `## [Unreleased]` and
historical sections are taken over as they are. The subjects of user-facing
commits are then not added; the candidate PR lists them instead, so that a reviewer
can check whether the notes leave something out. Only when there are no notes do
the subjects of user-facing non-merge commits become the notes. The generated
`.release-candidate.json` records the source, previous publication, and proposed
version. It is an audit record, not an approval.

## Updates, interruptions, and deliberate edits

- Repeated preparation of the same source is idempotent. Updates retain ancestry
  and use fast-forward ref updates, including recovery after PR creation failed.
- Candidate code or generated-file edits stop regeneration rather than being
  overwritten. Put intended changes on `main` through another reviewed PR.
- Manual PR titles and text outside the generated description markers are kept.
  Do not remove those markers. Avoid editing the description during a running
  preparation job; GitHub metadata edits are not a transactional editor session.
- `main` advancing does not refresh an open candidate. Rerun **Prepare release**
  to bring it up to date before merging.
- Closing a PR without merging pauses its candidate line. Reopen it and rerun
  **Prepare release**.
- If an explicit version override is withdrawn and no releasable changes remain,
  the stale PR is closed with an explanation; outside review notes are retained.
- A draft release blocks a new preparation. Finish or explicitly resolve the
  interrupted publication first. A tag or published version must never be moved.

For recovery, rerun **Prepare release** on `main`. This is a preparation retry,
not a publication button. Failures are visible rather than silently retried. Do
not solve them by bypassing branch protection or force-pushing. A candidate whose
recorded source diverged from the current `main` history is rejected for review.
