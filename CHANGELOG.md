# Changelog

Notable user-facing changes are recorded here. The project uses semantic versions;
`Cargo.toml` is the version authority. `Unreleased` entries are not a published
release. Published artifacts and their publication dates are recorded in
[GitHub Releases](https://github.com/IamK77/Lattice/releases).

## [Unreleased]

### Changed

- Building from source now requires Rust 1.98 or newer. The minimum follows the
  latest stable Rust release minus two minor versions.
- Rust API: a failed ledger write is now an error instead of a panic.
  `run_until_quiescent` returns `KernelError::Ledger`, and `EventLog::append`
  returns `AuditViolation::LedgerWrite`; close that kernel and open the ledger
  again. `KernelError` and `AuditViolation` are non-exhaustive, so a `match` on
  them needs a `_` arm, and `RenderEvent` has a new variant, `LedgerFailed`.
- Rust API: the kernel, the ledger, the context gate, the agent loop and the
  model adapters now live in the `lattice-core` crate. Paths under `lattice::`
  still work. `EventLog::register_types`, `EventLog::collect_where`,
  `LogReader::collect_where`, `Redactor::apply_text` and
  `StreamHost::open_derived_with` are gone; declare event types when opening a
  ledger, and use `scan_back`, `Redactor::apply` and `StreamHost::open_derived`
  or `open_observing`.
- `Run` waits for its command, however long it takes. Before, a command that ran
  longer than a second moved to the background by itself. While it waits, an
  interrupt stops the command, and so does closing the conversation. To let a
  command go on without the agent waiting for it, press Ctrl+B in the terminal
  interface; when several run, choose one from the list. Inside tmux, whose own
  prefix is Ctrl+B, press it twice. The agent can still start a command in the
  background itself.
- While `Run` waits for a command, what the program does between two steps waits
  as well: changing the model, installing or removing a component, and starting
  or cancelling an expert. An expert asked for next to a command starts only
  when that command has ended or moved to the background. A client that attaches
  to `lattice serve`, or asks it for older history, gets its answer then too.
- `yieldAfterMs` in the configuration of the shell component is accepted and
  ignored. A complete assembly of your own (`LATTICE_ASSEMBLY`) needs the wire
  `ui.answer` to `shell.answer` to move commands to the background; Ctrl+B says
  so when it is missing. A shell that such an assembly runs in a process of its
  own also needs the wire `ui.interrupt` to `shell.control` and today's component
  declaration; without them an interrupt does not stop its commands. Exporting
  the assembly again gives you both wires.
- Stopping `lattice serve` cancels the turns that are running instead of waiting
  for them to end.
- The terminal interface says `Compacting` on the activity line while the context
  is being compacted, by itself or with `/compact`, and Esc stops either. The
  context panel starts with how full the window is and, once automatic compaction
  has stopped, with the reason. When a compaction fails, is cancelled or is
  skipped, one line above the input says so in plain words.
- Rust API: `view::activity::Outcome` has a new variant, `Stopped`.
- `Watch` keeps going when it cannot read part of a directory tree and lists the
  paths it does not cover as `unwatched`. Before, the whole watch failed.
- On macOS, a `Watch` with `recursive: false` on a directory names the directory,
  not the file that was added or removed in it.

### Removed

- The Ink client in `clients/ink`. Use the built-in terminal interface instead.
  `lattice serve` and the messages it exchanges with clients are unchanged; to
  write your own client, see the
  [daemon protocol (Chinese)](docs/contracts/07-daemon-protocol.zh-CN.md) and
  the small client in `scripts/daemon-client/`.

### Fixed

- On macOS, `Watch` no longer hangs on a directory tree that contains a named
  pipe.
- Adding a model in the model panel now applies the same checks as first-run
  setup. An incomplete address, a `[redacted]` placeholder, or an unusable
  variable name is refused in the form, instead of being saved as a model that
  never appears or never answers. A trailing slash in the address is dropped.
- A message that is not sent because the context could not be compacted ends as
  `Stopped`, with the reason. Before, it ended as `Interrupted`, as if you had
  pressed Esc. The event behind it, `core.control.interrupted`, says why in a new
  field, `cause`.
- The notice that automatic compaction is paused stays in the status bar of a
  narrow terminal. Before, it was the first thing dropped next to a long model
  name.

## [0.1.0]

### Added

- Terminal AI agent with configurable model endpoints, project instructions,
  file and command tools, and resumable, auditable conversation history.
- Composable components connected through serializable event contracts, with
  optional browser, language-service, desktop, and frontend integrations.
- English and Simplified Chinese product and setup guides.
- initialize Lattice (d83a2c5c9514).
- establish Cargo-based release versioning (45d2d07d5000).
- prepare reviewable releases from protected source branches (532f608a763d).
- bind native release archives to verified build inputs (a8581d1c1044).
- publish approved releases with provenance and recoverable drafts (e90b6ca12f36).
- synchronize stable history through protected native pull requests (821102229599).
- tui: select authorization decisions in a bottom panel (3e718e67aaa2).
- experts: persist activation and capture execution recipes (d95f6a467c1a).
- experts: add an audited management panel prototype (de9b3b885f88).
- add flow operation grants and live interface permissions (0c349a8481f8).
- connect session identities and scoped authorization controls (8ea80dea0fd6).
- complete operation permission controls across frontends (241124a82cd4).
- add an interactive conversation grants panel (c514f5bdab7c).
- cli: guide first-run model setup before entering the TUI (cd32bb77f451).
- cli: discover provider models and review capabilities during setup (e1d7fc4a8620).
- cli: accept token units and use capability checkboxes (60c5e225b925).
- cli: streamline and localize model setup (8bf01a391332).
- cli: present model setup as replaceable pages (bbff42ea8b78).
- cli: expand provider setup and Chat compatibility (61dd8d673206).
- cli: complete provider protocol choices and defaults (ddf7f1059e41).
- background: unify stable stream-scoped work references (316e740de40f).
- tui: show per-turn time and usage beside activity phrases (84048dffc64b).
- tui: show call-scoped streaming token progress (30d0dd8774b7).

### Changed

- Replace terminal authorization y/n input with a bottom choice panel: Up/Down
  selects, Enter confirms, and Esc refuses. Refusal is selected by default;
  pending authorization preserves the chat draft and cursor without changing
  permission scope or audit behavior.
- Adopt Apache-2.0 and provide contribution, security-reporting, and support paths.
- Make `Cargo.toml` the formal version source. Development builds are visibly
  distinguished from release builds; commit counts no longer change the version.
- Use English Conventional Commits without a custom `Type:` trailer requirement.

### Fixed

- **Breaking:** split `fs-tools` into `fs-reader` / `fs-writer` and
  `skill-library` into `skill-consumer` / `skill-installer`. Read-only experts
  no longer inherit file mutation or skill installation; their tool catalogs
  reflect only active providers. Combined constructors and process entrypoints
  are removed. Custom assemblies and overlays require explicit migration; see
  [the migration guide](docs/development/capability-split-migration.md). This is not an OS
  sandbox and does not change runtime-owned persistence or network access.
- Preserve expert failures and cancellations in both foreground and background
  `ask` reports, including structured errors and child-ledger references. A
  missing reply is no longer reported as success; valid empty replies remain
  successful. Failed expert calls are not automatically retried.
- patch h2 and add supply-chain verification (b5f1761384d9).
- align the minimum Rust version with file locking (cafdc62f6146).
- correct command help and operational guidance (b3604403c8e2).
- allow exact commit comparison paths in repository API client (996e79574177).
- audit indirect advisories and replace unsound lru dependency (d8de7fcec32a).
- synchronize diverged histories through a reusable integration branch (7407dc109d22).
- deps: bump the compatible-rust group across 1 directory with 7 updates (0bbc88168cb3).
- deps: bump tungstenite from 0.28.0 to 0.30.0 (5590cead3602).
- preserve expert failures in parent ask reports (2c2e42e9a990).
- experts: defer occasional management tools (9e3a1724368d).
- experts: reject overlapping project and personal identities (cf906a4c3c9f).
- cli: preserve the existing exit completion prefix (7afb337029eb).
- cli: keep authorization wait animations redrawing (cf23d24adfdd).
- add permission hotkeys and reuse unchanged transcript layout (42d08cb892d9).
- keep approval details transient and expose grant choices (49b0ce828492).
- restore CI compatibility for operation permissions (c21f8ba93c32).
- deps: bump html5ever from 0.39.0 to 0.40.1 (ab93b5eac876).
- deps: bump base64 from 0.22.1 to 0.23.1 (42f92e3e35a8).
- deps: bump jsonschema from 0.49.2 to 0.58.5 (ed0b889571e6).
- deps: bump tree-sitter from 0.25.10 to 0.26.13 (b679d5d3cc7c).
- deps: bump libc (4ba5f9c4a346).
- responses: declare hosted search for trigger compaction history (2c2b31d96834).
- web: compare HTML break tags without ambiguous conversion (0761a574cde4).
- model: exclude non-tool interruptions from tool replies (c327a3e713d1).
- startup: exclusively create fresh TUI ledgers (269afe94bf4e).
- tabs: collect sessions after side startup failures (603ca5cfe8db).
- skills: preserve explicit invocation and reload content (f8a732b90230).
- skills: replace unmaintained YAML parser (1bb37ed68236).
- skills: keep YAML diagnostics free of source snippets (8e72f41c4c8b).
- anthropic: reject malformed and incomplete tool arguments (9da2f9bec3f1).
- deps: bump the compatible-rust group with 4 updates (052d0a58e455).
- deps: bump reqwest from 0.12.28 to 0.13.5 (2f8b6d64e792).
- deps: bump reqwest from 0.12.28 to 0.13.5 (4ba804df3f92).
- deps: preserve native TLS across reqwest upgrade (6b948e7ca56e).
- models: report malformed SSE data without releasing tool calls (b28dfbb7f03d).
- loop: consume each model call outcome once (59ee683aacb0).
- loop: preserve outcome ownership during recovery (55ec5771aace).
- setup: retain diagnostics when terminal display fails (1f386c1b114d).
- cli: retain per-task stream ownership in background panel (5cb531a59954).
- background: tolerate derived alias cache publication failure (be42c7eea394).
- tui: preserve table columns when wrapping replies (19a1e3d867a1).
- tui: align table metrics and preserve reading anchors (4e250216bf81).
- tui: show interrupted turn outcomes in the status line (de6fb7961ea7).
- tui: consume separators at full-width table wraps (db0d417575d9).
- tui: keep queued wakes from acknowledging chat input (34df542a8fee).
- tui: preserve waiting guidance beside turn summary (7dafa824940f).
- tui: resume queued input summaries after older turn endings (c6a1d993f9d4).
- recovery: keep expected derived-cache misses quiet (df24ac14263d).
- tui: show queued input only after model inclusion (fba94c31db3e).
- tui: keep input positions independent of grouping (5bd1e5e7e83b).
- recovery: treat absent caches as normal empty state (ab73390317ac).
- tui: distinguish idle input and preserve content positions (467f7999c19a).
- tui: keep separator anchors distinct from group headings (da6c73c05828).
- deps: bump jsonschema from 0.58.6 to 0.59.0 (838df45ac90e).
- deps: bump serde-saphyr from 1.3.0 to 2.0.0 (41f10221d2b1).
- deps: bump the compatible-rust group across 1 directory with 4 updates (f736306ae00b).
- web: disambiguate attribute names after parser update (0c855e8705e6).
- skills: preserve non-finite YAML rejection with serde-saphyr 2 (85794b5ec0c7).
- deps: bump tokio from 1.53.3 to 1.54.1 in the compatible-rust group (75757aff78d6).
- deps: restore advisory checks after exception expiry (88eab11982d2).
- deps: update ws for the frontend audit (c6ab3903fa76).

### Security

- Update the locked h2 dependency to 0.4.16 for RUSTSEC-2026-0258.
- Add dependency/source/license checks, pinned CI actions, and time-limited
  review records for existing transitive maintenance advisories.
- Document that tool execution is not a sandbox, interruption is not rollback,
  and retained or model-bound data can contain secrets.

### Breaking changes

- split expert file and skill capabilities (03af4828d4fa).
- experts: streamline management snapshots and follow-up actions (62fa0cede415).
- models: support local system prompt supplements (a4a167c0aaaf).
- context: wait for accepted compaction before continuing (5387007d079d).

