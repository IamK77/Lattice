# Skill compatibility

[中文](skill-compatibility.zh-CN.md)

A skill is a directory containing `SKILL.md` and optional resources. Installing that directory, loading instructions, and successfully performing a task are different operations. This page records the source review and first consumption-correctness slice of #59; it does **not** declare the complete skill-management project delivered.

## There is not one host-independent “latest skill format”

The primary-source review captured the following pages on 2026-10-12. These are observation dates, not claimed release dates. Mutable documentation is not proof of every installed client version's behavior.

| Layer | Primary source | What it defines |
| --- | --- | --- |
| Open Agent Skills format | [Specification](https://agentskills.io/specification) | A directory, YAML frontmatter, Markdown instructions and optional resources. Required `name`/`description`; optional `license`, `compatibility`, `metadata`, experimental string `allowed-tools`. |
| Claude Code host | [Skills](https://code.claude.com/docs/en/skills) | More permissive missing metadata, discovery scopes, invocation flags, argument substitution, dynamic execution and other host behavior. The current page also accepts YAML lists for `allowed-tools`. |
| Codex host | [Skills](https://developers.openai.com/codex/skills) and [OpenAI sidecar reference](https://github.com/openai/codex/blob/main/codex-rs/skills/src/assets/samples/skill-creator/references/openai_yaml.md) | Discovery and invocation conventions; optional `agents/openai.yaml` with interface metadata, implicit-invocation policy and external-tool dependencies. |
| Distribution | [Claude marketplaces](https://code.claude.com/docs/en/plugin-marketplaces), [OpenAI public plugins](https://github.com/openai/plugins) | Packages and indexes, potentially containing multiple skills and non-skill capabilities. These are not interchangeable with `SKILL.md`. |

The open specification still uses YAML plus Markdown, not a replacement format. `$ARGUMENTS`, Claude invocation flags and the OpenAI sidecar are not universal requirements of that base format. Conversely, recognizing the base format does not implement those host semantics.

## What the current implementation actually does

- Scans `~/.lattice/skills`, which is the person's own, and then `.lattice/skills`, `.agents/skills` and `.claude/skills` of the project, in that order. The first one of a name counts. It does not look in other home or ancestor directories. Files somewhere on the machine are not evidence of installation in the active library.
- Reads a skill of the project only if its `SKILL.md` really lies in the project: the repository, or the working directory outside a repository. A link within it is followed. A skill that links elsewhere stays in the model's list as unavailable, with the reason, and is not read. A library outside the project that a custom assembly names in `dirs` may link anywhere.
- Installs with `lattice skill add`, from a folder on this machine or an `https://` address of a Git repository, after showing the whole `SKILL.md`, the names of the other files, and what of it Lattice does not support. See [Skills](skills.md). In a conversation in the terminal, the model can ask for one with `InstallSkill`, and a card shows you the same. With `lattice -p` and for experts, the tool only names that command. In an assembly of your own, the component `skill-installer` still installs after you agreed to the source.
- Compares a skill that was installed for all projects with its record each time it is loaded. One that has changed is not used until it is updated or removed.
- Honors `disable-model-invocation: true`, which keeps a skill for `/name`, and `user-invocable: false`, which keeps it for the model.
- Gives each skill one line in the model's list. Line breaks in a description become spaces, characters that cannot be seen are left out, and an unusable skill is listed with a reason that does not repeat its text; `LoadSkill` gives the details.
- Validates names and descriptions, permits a missing name by taking the directory name, and requires a present name to match the directory. Names remain ASCII lowercase letters/digits/single hyphens. The specification's Unicode wording is ambiguous; this delivery does not silently broaden path/name rules.
- Accepts string and string-list `allowed-tools`. This is syntax compatibility only: neither form changes tool grants or the authorization path.
- Loads body/resources on demand with existing size and resource-path limits. A skill that the model has loaded is not repeated while that result is still in what the model was given last and the skill is unchanged: the answer says that it is loaded. When a compaction has taken the result away or shortened it, or the skill has changed, the content comes again. Using the skill yourself with `/name` does not count as loading it. That something is on the ledger does not count, because the model may not have it any more.
- Gives exact skill names precedence over longer prefix suggestions. Reserved application commands retain precedence. In the Rust TUI, Tab completes the name token without removing argument text, folded pastes or image markers; Enter on a skill prefix keeps the draft. Unknown command-shaped names retain drafts and show local feedback.
- Preserves a recognized skill's trailing argument whitespace; expansion substitutes the existing whole `$ARGUMENTS` form and changes only the message's text, keeping its image payload.

A reserved-name skill is not yet available through a separate structured selection; that belongs to the remaining catalog/invocation work. Existing aliases and ordinary non-command paths retain their frontend behavior.

## Known gaps — do not infer full compatibility

These remain open in #59:

- OpenAI's `policy.allow_implicit_invocation` in `agents/openai.yaml` is not enforced. Do not rely on it as a restriction.
- Positional/named arguments, escaped placeholders and exact host parameter semantics are not implemented. The current whole-string replacement can misinterpret indexed or similarly named placeholders; do not use those templates until the dedicated argument parser lands.
- Host variables, dynamic commands, hooks, fork/agent context, model overrides and explicit external dependencies do not have the required compatibility diagnostics/enforcement yet. Successful parsing or installation is not proof that such a skill works here.
- Invalid/shadowed entries, unreadable roots and unsupported metadata do not yet have the shared diagnostic catalog or complete human-facing presentation required by #59.
- Lattice's schema is an implementation compatibility profile, not an official schema shipped by Agent Skills. It remains more permissive about `metadata` values and empty `compatibility` than the current open specification. The open specification requires string metadata values and nonempty compatibility when present; stricter validation/migration needs explicit follow-up coverage.
- The runtime consumer/installer remain split. Installation by the model with a preview, marketplaces and management in the terminal interface are later #59 slices. The source review does not implement a marketplace or activate any plugin capabilities.

The #59 handoff intentionally specifies some future behavior that differs from Claude, including errors for missing positional arguments. That is a Lattice contract choice, not claimed host parity. Known unmet runtime dependencies must remain explicit; merely finding a command in `PATH` is not version verification.

## Verification boundary

Regression tests cover exact names, explicit completion, whitespace/fold/image preservation, repeat loads, both supported `allowed-tools` syntaxes and invalid list members. Synthetic kernel tests inspect the expanded event referenced by the model request; real frontend handlers are exercised without provider credentials. Negative controls must fail against the old behavior. This is not real-account testing, full host emulation, human acceptance of the remaining management UI, or installation of a new binary.
