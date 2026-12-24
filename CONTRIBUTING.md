# Contributing to Lattice

[Home](README.md) · [Development references](docs/development/README.md) · [Contributor rules](CLAUDE.md)

Contributions should make Lattice easier to use, understand, or customize. For a new capability or a change to the architecture, discuss the user problem and intended behavior before implementing a broad redesign.

## Report a problem

Include the Lattice version, operating system, relevant configuration **without credentials**, reproduction steps, and expected versus observed behavior. Say whether the issue also occurs with optional integrations disabled, if you tested that.

Do not attach an entire conversation history or dump the environment. Tool results, screenshots, and local state may contain secrets. Use a minimal synthetic reproduction and review every excerpt before sharing it.

## Make a focused change

- Start from an issue sized to the change. A small fix needs only the problem and how to verify the fix (the **Small fix** form). A new capability or design change also states the desired outcome, acceptance criteria, and non-goals (the **Feature request** form).
- Read the affected implementation and its contract first. Keep unrelated changes out of the patch.
- Add a regression test for new behavior or a bug fix. Show that the test detects the incorrect behavior, then restore the intended implementation precisely.
- Run the affected tests, not the full suite by default. Do not run multiple Cargo builds against the same target directory at once.
- Use observable synchronization in tests instead of sleeps. Report ignored tests and unverified integrations explicitly.
- Keep tests out of `~/.lattice`, which holds real conversations. Give the code a temporary path; where it only looks at `HOME`, start the test with `ran_in_own_home` from `tests/common/own_home.rs`. CI runs the suite through `python3 scripts/check_test_home.py`, which fails when a test reads or changes a default file. The same command works locally and uses a synthetic home.
- Do not submit real credentials, personal conversation records, local runtime directories, or internal experiments. Use synthetic fixtures and preserve third-party attribution.

Typical checks, run from the repository root:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --test bridge --no-fail-fast
```

Replace `bridge` with the affected test target. The complete Rust suite is `cargo test --workspace --no-fail-fast`. Some tests start Python 3 subprocesses. The scripts that check the daemon from another language need Node.js (CI uses Node 22) and no packages:

```sh
node --test scripts/daemon-client/*.test.mjs
```

Real model endpoints, browser integrations, and desktop permissions require separate explicit verification. A skipped check is not a passing check.

## Preserve the boundaries

Components communicate through serializable data. Rust is the implementation language of the core and bundled components, not a requirement for external components. Restore state from recorded history; do not re-execute historical side effects. Context compaction changes the model's view, not the audit record.

Each call has one outcome. An interruption is an unknown-effect ending, not proof of failure or permission to retry. Reuse the common settlement rules rather than adding a consumer-specific definition. Do not describe self-declared tool permissions or process isolation as a sandbox, and do not hide read errors by treating them as missing data.

The [contributor rules](CLAUDE.md) are in English. The [overview](docs/development/architecture-overview.zh-CN.md), [design decisions](docs/development/architecture-decisions.zh-CN.md), and seven detailed [contract notes](docs/contracts/) are in Chinese; machine-readable interfaces are in [schemas](schemas/). The [development reference map](docs/development/README.md) distinguishes normative contracts, current implementation references, historical probes and point-in-time acceptance records.

## Branches and pull requests

Follow the [contribution workflow](docs/maintenance/workflow.md) ([中文](docs/maintenance/workflow.zh-CN.md)): `main` is the only long-lived branch. Work starts on `feature/`, `fix/`, `docs/`, or `chore/<issue>-<description>` from `main` and returns through a pull request into `main`. Do not push directly to `main`.

Link the issue with `Closes #n`; merging the pull request into `main` closes it. When the criteria need a hands-on check that automated tests cannot cover, the maintainer labels the issue `needs-acceptance` before merging. Link such an issue with `Refs #n` instead, editing the pull request body if the label comes after it was opened. The issue stays open with a comment on what remains to check, and is closed and unlabeled once the acceptance result is recorded.

Use merge commits, not squash or rebase merges. A pull request's English Conventional Commit title and body become its default merge message. Classify the actual change; merge commits are excluded from release change classification. `main` requires the `workflow`, `check`, `frontend`, `msrv`, and `security` checks. The macOS check, `platform`, also runs but is [temporarily not required](docs/maintenance/workflow.md#protected-branch) while GitHub is short of macOS runners; fix it if it ran and failed. See the workflow for release authorization and the single-maintainer review limitation.

Workflow and release maintenance scripts use Python 3.12. Run their regression tests when changing these checks:

```sh
python3.12 -m unittest discover -s scripts -p 'test_*.py' -v
```

## Language and commits

Code comments, assertions, and diagnostics are in English. The public README and getting-started path have English and Simplified Chinese versions; keep paired instructions and examples aligned. Deeper documentation may remain in Chinese, with language labels on English entry links.

Write commit subjects and bodies in English. Follow Conventional Commits: `type: description` or `type(scope): description`, for example `feat: add model switching` or `fix(cli): handle missing credentials`. Allowed types are `feat`, `fix`, `perf`, `refactor`, `docs`, `test`, `style`, `chore`, `ci`, `build`, and `revert`. Mark incompatible changes with `!` or a `BREAKING CHANGE:` footer and document migration. No custom `Type:` trailer is required. `Cargo.toml` owns the formal version; Git only identifies development builds. See [versioning](docs/maintenance/versioning.md) ([中文](docs/maintenance/versioning.zh-CN.md)) and [CHANGELOG.md](CHANGELOG.md).

Repository instructions do not authorize a push, release, program installation, service restart, or destructive action on a maintainer's behalf.

## License and community

Lattice is licensed under [Apache-2.0](LICENSE). Contributions are accepted under the project license; do not contribute material you cannot license accordingly. Preserve [NOTICE](NOTICE) and third-party sources and attribution, including [assets](assets/README.md). Dependencies and external components retain their own licenses.

Follow the [Code of Conduct](CODE_OF_CONDUCT.md). See [Support](SUPPORT.md) for usage questions, [Security](SECURITY.md) for private vulnerability reports, and [Maintainers](MAINTAINERS.md) for project responsibility.
