//! The skill library: on-demand procedural knowledge for the model, aligned
//! with the open Agent Skills standard (agentskills.io). A skill is a folder
//! whose SKILL.md carries YAML frontmatter (canon: schemas/skill_frontmatter.json)
//! followed by markdown instructions; the folder may bundle reference files
//! and scripts.
//!
//! Three-tier loading: the resident cost is one listing line per skill (the
//! assembly generator computes it via [`listing_prompt`] and carries it as
//! the consumer instance's prompt override); the body enters context through
//! LoadSkill or explicit slash expansion; bundled files only when fetched by
//! name. The consumer never executes scripts or installs anything. Executing
//! bundled scripts requires a separately assembled execution tool and follows
//! that assembly's gates. The `allowed-tools` frontmatter field is accepted
//! for compatibility and deliberately ignored.
//!
//! Skills are resolved from the configured directories on every call (first
//! directory wins on a name clash), so new folders are immediately loadable.
//! Refresh updates the menu; resident prompt adoption follows cache rules.
//! The separate installer fetches from a folder or an https:// address of a Git
//! repository, validates before landing, records a decision, and notifies connected consumers.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::contracts::component::{
    ComponentManifest, EffectSurface, PortDecl, RuntimeKind, WireSuggestion,
};
use crate::contracts::core_events as ce;
use crate::contracts::event::{EventDraft, EventEnvelope, EventTypeDecl};
use crate::kernel::host::{Component, Ctx};
use crate::kernel::log::LogReader;
use crate::skills::{self, Differences, Place};

use super::model_common::{answer_index, is_chosen_answer};
use super::place::{Project, Walk};
use super::settings::{self, NotOurs};

pub mod asking;

pub const CONSUMER: &str = "skill-consumer";
pub const INSTALLER: &str = "skill-installer";

/// Decision event recorded for every installation (reason mandatory).
pub const SKILL_INSTALLED: &str = "skill.installed";

/// The invokable-skills menu, said to the ledger whenever it changes: name +
/// description per usable skill. Frontends fold it into their `/` palette —
/// late clients get it in the replay, a hot-installed library announces it
/// the moment it arrives. Emitted only when different from the last listing
/// on the ledger (a process-hosted library cannot see the ledger and
/// re-announces each boot — the honest degradation).
pub const SKILL_LISTING: &str = "skill.listing";

/// Default scan order: Lattice's own directory first (also the install
/// target), then the ecosystem's shared conventions, so skills installed by
/// other tools are visible here too. First directory wins on a name clash.
pub fn default_dirs() -> Vec<String> {
    vec![
        "./.lattice/skills".to_string(),
        "./.agents/skills".to_string(),
        "./.claude/skills".to_string(),
    ]
}

fn frontmatter_canon() -> &'static jsonschema::Validator {
    static CANON: OnceLock<jsonschema::Validator> = OnceLock::new();
    CANON.get_or_init(|| {
        let schema: Value =
            serde_json::from_str(include_str!("../../schemas/skill_frontmatter.json"))
                .expect("canon schema files are valid JSON");
        jsonschema::validator_for(&schema).expect("canon schema files compile")
    })
}

pub fn installer_manifest() -> ComponentManifest {
    ComponentManifest {
        name: INSTALLER.into(),
        version: env!("CARGO_PKG_VERSION").into(),
        runtime: RuntimeKind::Inproc,
        entry: format!("builtin:{INSTALLER}"),
        inputs: vec![PortDecl::new("execute", &[ce::TOOL_EXEC_STARTED])],
        outputs: vec![
            PortDecl::new("outcome", &[ce::TOOL_EXEC_COMPLETED]),
            PortDecl::new("audit", &[SKILL_INSTALLED]),
            PortDecl::new("changed", &[ce::WAKE]),
        ],
        events: vec![EventTypeDecl::decision(SKILL_INSTALLED, "A skill was installed into the library")
            .with_schema(json!({"type":"object", "required":["name","source"],
                "properties":{"name":{"type":"string"},"source":{"type":"string"},"sha256":{"type":"string"}}}))],
        default_wiring: vec![],
        capabilities: Some(EffectSurface {
            reads: vec!["*".into()], writes: vec!["<skills>".into()],
            network: vec!["*".into()], executes: true, reversible: false,
            admits: Some("skills".into()),
        }),
        implements: vec!["tool-provider".into()],
        tools: vec![json!({
            "name":"InstallSkill",
            "description":"Install a skill from a local directory or the https:// address of a git repository. The source must contain SKILL.md and pass frontmatter validation. A reason is mandatory and audited. The skill is immediately loadable; the connected consumer refreshes its menu, while prompt changes follow normal cache rules.",
            "parameters":{"type":"object","properties":{"source":{"type":"string"},"reason":{"type":"string"}},"required":["source","reason"]},
            "effects":{"reads":["*"],"writes":["<skills>"],"network":["*"],"executes":true,"admits":"skills"}
        })],
        prompt: None,
        handle_timeout_ms: Some(120_000),
        ..Default::default()
    }
}

pub fn consumer_manifest() -> ComponentManifest {
    ComponentManifest {
        name: CONSUMER.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        runtime: RuntimeKind::Inproc,
        entry: format!("builtin:{CONSUMER}"),
        inputs: vec![
            PortDecl::new("execute", &[ce::TOOL_EXEC_STARTED]),
            // A "my folders changed" wake comes back here (see the `changed`
            // output): rescan and refresh the listing fragment — no model turn
            PortDecl::new("refresh", &[ce::WAKE]),
            // The expansion station on the user-input line: a message that
            // begins with /skill-name is expanded (the skill body replaces
            // it, arguments substituted) and re-emitted on `expanded`; any
            // other message is forwarded untouched. The user already decided
            // — no model round-trip, and both the original and the expansion
            // are on the ledger, causally linked.
            PortDecl::new("input", &[ce::USER_MESSAGE]),
        ],
        outputs: vec![
            PortDecl::new("outcome", &[ce::TOOL_EXEC_COMPLETED]),
            // The consumer owns menu snapshots, never installation decisions.
            PortDecl::new("audit", &[SKILL_LISTING]),
            // The standing watch on the skill folders fires here; wire it
            // back to `refresh` (a legal ring) so a folder dropped in by hand
            // is sensed without a restart and without costing a model call
            PortDecl::new("changed", &[ce::WAKE]),
            // The far side of the expansion station (see `input`)
            PortDecl::new("expanded", &[ce::USER_MESSAGE]),
        ],
        events: vec![EventTypeDecl::new(
            SKILL_LISTING,
            "The current invokable-skills menu (frontends fold it into their / palette)",
        )
        .with_schema(json!({
            "type": "object",
            "required": ["skills"],
            "properties": {
                "skills": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "required": ["name", "description"],
                        "properties": {
                            "name": {"type": "string"},
                            "description": {"type": "string"},
                        },
                    },
                },
            },
        }))],
        // The self-referential ring no environment rule could guess: the
        // standing watch on the skill folders comes back to refresh
        default_wiring: vec![WireSuggestion {
            from: "self.changed".to_string(),
            to: "self.refresh".to_string(),
        }],
        capabilities: Some(EffectSurface {
            reads: vec!["<skills>".to_string()],
            reversible: true,
            ..Default::default()
        }),
        implements: vec!["tool-provider".to_string()],
        tools: vec![json!({
            "name": "LoadSkill",
            "description": "Load a skill by name: returns the skill's full \
                instructions (its SKILL.md body). Pass `file` to fetch a bundled \
                file from the same skill's folder instead (a reference document, \
                a template). A skill whose instructions you can still read in this \
                conversation is not repeated. The result carries `dir`, the skill's directory — \
                use it as the path prefix when running the skill's bundled \
                scripts, if this assembly provides an execution tool. Loading \
                a skill does not grant execution or installation capabilities.",
            "parameters": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "file": {"type": "string"},
                },
                "required": ["name"],
            },
            "effects": {"reads": ["<skills>"], "reversible": true},
        })],
        prompt: None,
        handle_timeout_ms: Some(120_000),
        ..Default::default()
    }
}

// ── Frontmatter ─────────────────────────────────────────

/// Split a SKILL.md into (frontmatter YAML, markdown body).
/// The file must open with a `---` line; the next `---` line closes the header.
/// The canon's own rule for a skill name (schemas/skill_frontmatter.json):
/// lowercase letters, digits and single hyphens. Written out rather than
/// regex-matched because it is three lines and the canon is the authority
/// either way — what matters is that it admits no separator, no dot, and no
/// empty string, so a name can never become a path to somewhere else.
pub fn is_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Why a skill cannot be used.
///
/// The system prompt names such a skill, and that is no place for what
/// somebody wrote into it: there `what` stands alone. It is always in our own
/// words. `detail` may repeat the skill's, and goes where tools answer.
struct Unusable {
    what: String,
    detail: Option<String>,
}

impl Unusable {
    fn because(what: impl Into<String>) -> Self {
        Self {
            what: what.into(),
            detail: None,
        }
    }

    fn in_detail(what: &str, detail: impl ToString) -> Self {
        Self {
            what: what.to_string(),
            detail: Some(detail.to_string()),
        }
    }

    fn in_full(&self) -> String {
        match &self.detail {
            Some(detail) => format!("{} ({detail})", self.what),
            None => self.what.clone(),
        }
    }
}

fn split_frontmatter(text: &str) -> Option<(&str, &str)> {
    let rest = text
        .strip_prefix("---\r\n")
        .or(text.strip_prefix("---\n"))?;
    for terminator in ["\n---\n", "\n---\r\n"] {
        if let Some(at) = rest.find(terminator) {
            return Some((&rest[..at], &rest[at + terminator.len()..]));
        }
    }
    // Frontmatter closed at end-of-file, no body
    rest.strip_suffix("\n---\n")
        .or(rest.strip_suffix("\n---"))
        .map(|yaml| (yaml, ""))
}

/// Parse and validate one SKILL.md against the canon. `dir_name` fills an
/// absent `name` (the ecosystem's common shorthand) and must match a present
/// one, per the specification.
/// Returns (frontmatter, body) or the reason the skill is unusable.
fn read_skill_text(text: &str, dir_name: &str) -> Result<(Value, String), Unusable> {
    let (mut front, body) = parsed(text)?;
    if front.get("name").is_none() {
        front["name"] = json!(dir_name);
    }
    if let Err(error) = frontmatter_canon().validate(&front) {
        let place = error.instance_path().to_string();
        let what = match place.split('/').nth(1) {
            Some("name") => "frontmatter fails the canon: `name` is not valid",
            Some("description") => "frontmatter fails the canon: `description` is not valid",
            Some(_) => "frontmatter fails the canon: a field is not valid",
            None => "frontmatter fails the canon: `description` is missing",
        };
        return Err(Unusable::in_detail(what, error));
    }
    if front["name"].as_str() != Some(dir_name) {
        return Err(Unusable::in_detail(
            "frontmatter name does not match the directory name",
            format!("{} in {dir_name:?}", front["name"]),
        ));
    }
    Ok((front, body))
}

/// The frontmatter as it stands, whether or not it keeps to the rules, and the
/// body.
fn parsed(text: &str) -> Result<(Value, String), Unusable> {
    let (yaml, body) = split_frontmatter(text)
        .ok_or_else(|| Unusable::because("SKILL.md has no YAML frontmatter"))?;
    let front: Value = serde_saphyr::from_str_with_options(
        yaml,
        serde_saphyr::options! {
            with_snippet: false,
            strict_booleans: true,
            duplicate_keys: serde_saphyr::DuplicateKeyPolicy::Error,
            merge_keys: serde_saphyr::MergeKeyPolicy::AsOrdinary,
            reject_unsupported_tags: true,
            non_finite_float_policy: serde_saphyr::NonFiniteFloatPolicy::Reject,
            budget: serde_saphyr::budget! { max_documents: 1 },
        },
    )
    .map_err(|e| Unusable::in_detail("frontmatter is not valid YAML", e))?;
    if !front.is_object() {
        return Err(Unusable::because("frontmatter is not a YAML mapping"));
    }
    Ok((front, body.to_string()))
}

/// The name of a skill that is not in a library yet, which is its own if it has
/// one and that of its folder otherwise, and its frontmatter.
pub(crate) fn identify(text: &str, folder: &str) -> Result<(String, Value), String> {
    let own = parsed(text)
        .ok()
        .and_then(|(front, _)| front["name"].as_str().map(str::to_string));
    let name = own.unwrap_or_else(|| folder.to_string());
    let (front, _) = read_skill_text(text, &name).map_err(|why| why.in_full())?;
    Ok((name, front))
}

fn read_skill_dir(library: &str, dir: &Path) -> Result<(Value, String), Unusable> {
    let dir_name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| Unusable::because("skill directory has no readable name"))?;
    let path = instructions(library, dir).map_err(Unusable::because)?;
    let text = std::fs::read_to_string(path)
        .map_err(|e| Unusable::because(format!("cannot read SKILL.md: {e}")))?;
    read_skill_text(&text, dir_name)
}

/// The real SKILL.md of a skill, if it may be read.
///
/// The same rule as for the project's rules file: skills come with a
/// repository, which is somebody else's work until proven otherwise, and a
/// link in it can name any file on this machine. So what the project offers
/// has to be the project's. A library that the assembly names outside the
/// project is the person's own, links included.
fn instructions(library: &str, dir: &Path) -> Result<PathBuf, String> {
    let real = dir
        .join("SKILL.md")
        .canonicalize()
        .map_err(|e| format!("cannot read SKILL.md: {e}"))?;
    let here = std::env::current_dir()
        .and_then(|here| here.canonicalize())
        .map_err(|e| format!("the working directory is unavailable: {e}"))?;
    let project = Project::around(&here);
    if project.names(&here, Path::new(library)) && !project.owns(&real) {
        return Err(
            "it links to a file outside this project, so it was not read. Do not open it \
             unless the user asks"
                .to_string(),
        );
    }
    Ok(real)
}

// ── Listing ─────────────────────────────────────────────

/// The skills that the person installed, as one look at the record says.
///
/// The library that they are in has a record of what was in each when the
/// person agreed to it. What is different now is not used, and what has no
/// record is the person's own.
struct Installed {
    /// The library that the record is about, without links. It may be gone.
    folder: Option<PathBuf>,
    records: Result<BTreeMap<String, skills::Installed>, String>,
}

fn without_links(library: &Path) -> Option<PathBuf> {
    library.canonicalize().ok().or_else(|| {
        let above = library.parent()?.canonicalize().ok()?;
        Some(above.join(library.file_name()?))
    })
}

impl Installed {
    fn read(own: &Place) -> Self {
        Self {
            folder: without_links(&own.skills()),
            records: skills::installed(own),
        }
    }

    /// Whether the record is about this library, however an assembly names it.
    fn is_about(&self, library: &str) -> bool {
        self.folder.is_some() && without_links(Path::new(library)) == self.folder
    }

    /// The record of the skill at `dir` in `library`. The error says that
    /// nobody knows.
    fn of(&self, library: &str, dir: &Path) -> Result<Option<&skills::Installed>, Unusable> {
        if !self.is_about(library) {
            return Ok(None);
        }
        let name = dir.file_name().and_then(|name| name.to_str());
        match &self.records {
            Ok(records) => Ok(name.and_then(|name| records.get(name))),
            Err(why) => Err(Unusable::in_detail(
                "the record of installed skills cannot be read",
                why,
            )),
        }
    }

    /// Those with a record that are not there. Their names stay taken, or a project's
    /// skill would get the place of one that is only waiting to be repaired.
    fn missing(&self, library: &str) -> Vec<&str> {
        let records = self
            .records
            .as_ref()
            .ok()
            .filter(|_| self.is_about(library));
        let names = records.into_iter().flat_map(BTreeMap::keys);
        names
            .filter(|name| !Path::new(library).join(name).join("SKILL.md").is_file())
            .map(String::as_str)
            .collect()
    }

    /// Whether all of a skill is as it was agreed to.
    fn check(&self, library: &str, dir: &Path) -> Result<(), Unusable> {
        let Some(record) = self.of(library, dir)? else {
            return Ok(());
        };
        if !dir.join("SKILL.md").is_file() {
            return Err(Unusable::because(MISSING));
        }
        let now = skills::fingerprints(dir);
        let now = now.map_err(|why| Unusable::in_detail(CHANGED, why))?;
        let different = Differences::between(&record.files, &now);
        if different.is_empty() {
            return Ok(());
        }
        let mut files = [different.changed, different.new, different.gone].concat();
        files.truncate(5);
        let files: Vec<_> = files.iter().map(|file| one_line(file)).collect();
        Err(Unusable::in_detail(CHANGED, files.join(", ")))
    }

    /// The same for its instructions alone, which is all that the list needs.
    fn check_instructions(&self, library: &str, dir: &Path) -> Result<(), Unusable> {
        let Some(record) = self.of(library, dir)? else {
            return Ok(());
        };
        let text = std::fs::read(dir.join("SKILL.md")).unwrap_or_default();
        let agreed = record
            .files
            .get("SKILL.md")
            .map(|file| file.sha256.as_str());
        match agreed == Some(sha256_hex(&text).as_str()) {
            true => Ok(()),
            false => Err(Unusable::because(CHANGED)),
        }
    }
}

const MISSING: &str = "its SKILL.md is not there. The user can run `lattice skill update` or \
                       `lattice skill remove` with its name";

const CHANGED: &str = "it has changed since it was installed, so it is not used. The user can \
                       run `lattice skill update` or `lattice skill remove` with its name";

/// Who may start a skill. Its author can keep one from the model, such as one
/// that deploys, or from the person, such as one that is only background.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Starts {
    pub model: bool,
    pub person: bool,
}

impl Starts {
    pub(crate) fn read(front: &Value) -> Self {
        let no = |value: &Value| match value {
            Value::Bool(yes) => !yes,
            Value::String(word) => {
                ["false", "no", "off"].contains(&word.to_ascii_lowercase().as_str())
            }
            _ => false,
        };
        // What is not clearly "no" keeps the model from it
        let kept = &front["disable-model-invocation"];
        Self {
            model: kept.is_null() || no(kept),
            person: !no(&front["user-invocable"]),
        }
    }
}

/// One entry discovered by a directory scan.
struct Discovered {
    name: String,
    starts: Starts,
    /// Ok(description) or Err(why this skill is unusable, in our words) —
    /// surfaced in the listing rather than silently dropped, so a broken skill
    /// is a visible problem, not a ghost.
    description: Result<String, String>,
}

/// Scan the directories in priority order; first occurrence of a name wins.
fn scan(own: &Place, dirs: &[String]) -> Vec<Discovered> {
    let installed = Installed::read(own);
    let mut found: Vec<Discovered> = Vec::new();
    for dir in dirs {
        // A missing directory is not an error, just empty
        for path in folders(dir) {
            let Some(name) = path.file_name().and_then(|n| n.to_str()).map(String::from) else {
                continue;
            };
            if found.iter().any(|s| s.name == name) {
                continue; // shadowed by an earlier directory
            }
            let front = installed
                .check_instructions(dir, &path)
                .and_then(|()| read_skill_dir(dir, &path))
                .map(|(front, _)| front);
            let starts = Starts::read(front.as_ref().unwrap_or(&Value::Null));
            let description = front
                .map(|front| front["description"].as_str().unwrap_or("").to_string())
                .map_err(|unusable| unusable.what);
            found.push(Discovered {
                name,
                starts,
                description,
            });
        }
        for name in installed.missing(dir) {
            if found.iter().all(|other| other.name != name) {
                found.push(Discovered {
                    name: name.to_string(),
                    starts: Starts::read(&Value::Null),
                    description: Err(MISSING.to_string()),
                });
            }
        }
    }
    found
}

/// From so many characters on, the list has only names.
const LONGEST_LIST: usize = 8000;

/// The resident listing: one line per skill, computed by the assembly
/// generator at startup and carried as the skill-consumer instance's prompt
/// override. None when no skills exist (zero resident cost when unused).
///
/// A skill has its one line here and cannot begin another, so none can pass
/// for a part of the prompt that is Lattice's own.
pub fn listing_prompt(dirs: &[String]) -> Option<String> {
    listing_prompt_for(&Place::of_person(), dirs)
}

/// The same for the person whose directory for Lattice this is.
pub fn listing_prompt_for(own: &Place, dirs: &[String]) -> Option<String> {
    let mut found = scan(own, dirs);
    // The model does not hear of what only the person may start
    found.retain(|skill| skill.starts.model);
    if found.is_empty() {
        return None;
    }
    let mut text = String::from(
        "Skills — packaged instructions for specific kinds of tasks. When a task \
         matches one below, call LoadSkill with its name BEFORE doing the task, \
         and follow the loaded instructions:\n",
    );
    for skill in &found {
        // Each request pays for this
        if text.chars().count() > LONGEST_LIST && is_skill_name(&skill.name) {
            text.push_str(&format!("- {}\n", skill.name));
            continue;
        }
        match &skill.description {
            _ if !is_skill_name(&skill.name) => {
                text.push_str("- (a folder whose name cannot be that of a skill)\n");
            }
            Ok(description) => {
                text.push_str(&format!("- {}: {}\n", skill.name, one_line(description)));
            }
            Err(why) => {
                text.push_str(&format!("- {}: (unavailable — {})\n", skill.name, why));
            }
        }
    }
    Some(text)
}

/// One skill, for the person who asks what there is.
pub struct Listed {
    pub name: String,
    /// The folder that it is in
    pub library: String,
    /// In the person's own folder, and not in the project's
    pub yours: bool,
    /// Where it was installed from
    pub origin: Option<skills::Origin>,
    /// Why it is not used
    pub problem: Option<String>,
    /// The folder with another of its name, which comes first
    pub hidden_by: Option<String>,
}

/// Every skill that is there, used or not, the person's own first.
pub fn list(own: &Place) -> Result<Vec<Listed>, String> {
    let mut records = skills::installed(own)?;
    let installed = Installed::read(own);
    let mut listed: Vec<Listed> = Vec::new();
    let mine = own.skills().display().to_string();
    // In the home directory the two are one
    let others = default_dirs().into_iter();
    let others = others.filter(|library| !installed.is_about(library));
    for library in std::iter::once(mine.clone()).chain(others) {
        let yours = library == mine;
        for path in folders(&library) {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let problem = installed
                .check(&library, &path)
                .and_then(|()| read_skill_dir(&library, &path).map(drop));
            let before = listed.iter().find(|other| other.name == name);
            listed.push(Listed {
                hidden_by: before.map(|other| other.library.clone()),
                origin: yours
                    .then(|| records.remove(&*name).map(|record| record.origin))
                    .flatten(),
                name: name.into_owned(),
                library: library.clone(),
                yours,
                problem: problem.err().map(|why| why.in_full()),
            });
        }
        // Those that are not there keep their names from the project's
        for (name, record) in std::mem::take(&mut records) {
            listed.push(Listed {
                name,
                library: library.clone(),
                yours,
                origin: Some(record.origin),
                problem: Some(MISSING.to_string()),
                hidden_by: None,
            });
        }
    }
    Ok(listed)
}

/// The folders with a `SKILL.md` in a library, but for hidden ones and what is
/// left from an installation.
fn folders(library: &str) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(library).into_iter().flatten().flatten();
    let hidden = |path: &Path| {
        let name = path.file_name().map(|name| name.to_string_lossy());
        name.is_none_or(|name| name.starts_with('.'))
    };
    let mut folders: Vec<_> = entries
        .map(|entry| entry.path())
        .filter(|path| !hidden(path) && path.is_dir() && path.join("SKILL.md").is_file())
        .collect();
    folders.sort();
    folders
}

/// The invokable menu as the listing event's payload: usable skills only
/// (a broken skill cannot be meaningfully invoked; it stays visible in the
/// resident prompt listing instead).
fn menu_payload(own: &Place, dirs: &[String]) -> Value {
    let skills: Vec<Value> = scan(own, dirs)
        .into_iter()
        .filter(|skill| skill.starts.person)
        .filter_map(|s| {
            s.description
                .ok()
                .map(|d| json!({"name": s.name, "description": d}))
        })
        .collect();
    json!({"skills": skills})
}

// ── The component ───────────────────────────────────────

pub struct SkillConsumer {
    dirs: Vec<String>,
    /// Whose installed skills may be in one of them
    own: Place,
    max_bytes: usize,
    exclusive: bool,
}

fn configured_dirs(config: Option<&Value>) -> Vec<String> {
    config
        .and_then(|c| c.get("dirs"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_else(default_dirs)
}

impl SkillConsumer {
    pub fn from_config(config: Option<&Value>) -> Self {
        let get = |key: &str| config.and_then(|c| c.get(key));
        Self {
            dirs: configured_dirs(config),
            own: Place::of_person(),
            max_bytes: get("maxBytes").and_then(Value::as_u64).unwrap_or(262_144) as usize,
            exclusive: get("exclusive").and_then(Value::as_bool).unwrap_or(false),
        }
    }

    /// Where the skill called `name` lives, if it is one of ours.
    ///
    /// The name is checked against the canon's own rule before it is joined to
    /// anything. Rust's `join` REPLACES the whole path when handed an absolute
    /// one, so `LoadSkill("/etc/whatever")` read straight out of the
    /// filesystem, and `"../.."` walked out the same way — "skills are only
    /// read from the configured folders" was not true of the one argument a
    /// model chooses freely. The bundled-file reader next door already guards
    /// its argument; this one was the way in that nobody had closed.
    fn resolve(&self, name: &str) -> Option<(&str, PathBuf)> {
        if !is_skill_name(name) {
            return None; // not a name at all — certainly not one of ours
        }
        let installed = self.installed();
        for dir in &self.dirs {
            let path = Path::new(dir).join(name);
            if path.join("SKILL.md").is_file() || installed.missing(dir).contains(&name) {
                return Some((dir, path));
            }
        }
        None
    }

    /// Say the menu to the ledger — but only when it differs from the last
    /// listing already there. No listing yet counts as an empty menu, so a
    /// skill-less boot stays silent and a restart repeats nothing. (A
    /// process-hosted library sees an empty ledger and honestly
    /// re-announces a non-empty menu each boot.)
    fn announce_listing(&self, ctx: &mut Ctx, causes: &[&str]) -> Result<(), String> {
        let payload = menu_payload(&self.own, &self.dirs);
        let last_skills = ctx
            .log()
            .scan_back_types(&[SKILL_LISTING], |event, _| {
                Ok(Some(event.payload["skills"].clone()))
            })
            .map_err(|e| e.to_string())?
            .unwrap_or_else(|| json!([]));
        if last_skills != payload["skills"] {
            ctx.emit("audit", EventDraft::new(SKILL_LISTING, causes, payload));
        }
        Ok(())
    }

    /// The expansion of a `/skill-name args` user message, or None when the
    /// message is not an invocation of an installed, usable skill (it is
    /// then forwarded untouched — a mistyped name reaches the model as
    /// typed, and the resident listing lets it help). `$ARGUMENTS` in the
    /// body is substituted; without the placeholder, non-empty arguments
    /// are appended, mirroring the ecosystem convention.
    fn expand(&self, text: &str) -> Option<String> {
        let rest = text.strip_prefix('/')?;
        let (name, args) = match rest.find(char::is_whitespace) {
            Some(at) => (&rest[..at], rest[at..].trim_start_matches([' ', '\t'])),
            None => (rest, ""),
        };
        if name.is_empty() {
            return None;
        }
        let (library, dir) = self.resolve(name)?;
        let read = self
            .installed()
            .check(library, &dir)
            .and_then(|()| read_skill_dir(library, &dir));
        let (front, body) = match read {
            Ok(skill) => skill,
            // Or the person would wait for a skill that nobody has loaded
            Err(why) => {
                return Some(format!(
                    "{text}\n\n[Lattice did not load the skill {name}: {}. Tell the user, and do \
                     not go on as if you had it.]",
                    // In our words only: this stands for Lattice
                    why.what
                ));
            }
        };
        if !Starts::read(&front).person {
            return None;
        }
        let body = self.truncate(body);
        Some(if body.contains("$ARGUMENTS") {
            body.replace("$ARGUMENTS", args)
        } else if args.is_empty() {
            body
        } else {
            format!("{body}\n\nARGUMENTS: {args}")
        })
    }

    fn installed(&self) -> Installed {
        Installed::read(&self.own)
    }

    fn truncate(&self, mut content: String) -> String {
        if content.len() > self.max_bytes {
            let mut cut = self.max_bytes;
            while !content.is_char_boundary(cut) {
                cut -= 1;
            }
            content.truncate(cut);
            content.push_str("\n[truncated]");
        }
        content
    }

    // ── LoadSkill ───────────────────────────────────────

    /// `can_read` tells whether the model still has this very result in front of
    /// it, from an earlier call.
    fn load(&self, arguments: &Value, can_read: impl Fn(&Value) -> bool) -> Value {
        let Some(name) = arguments["name"].as_str() else {
            return error(
                "skill.bad_request",
                "LoadSkill requires a `name`",
                "request",
            );
        };
        let Some((library, dir)) = self.resolve(name) else {
            return error(
                "skill.unknown",
                &format!("no skill named {name:?} in the library"),
                "request",
            );
        };
        let dir_display = dir.display().to_string();
        if let Err(why) = self.installed().check(library, &dir) {
            return unusable(name, &why.in_full());
        }

        // By any name for it, the instructions are the skill itself
        let main = dir.join("SKILL.md").canonicalize().ok();
        let is_main = |file: &&str| main.is_some() && dir.join(file).canonicalize().ok() == main;
        let file = arguments["file"].as_str();
        if let Some(file) = file.filter(|file| !is_main(file)) {
            if let Err(why) = instructions(library, &dir) {
                return unusable(name, &why);
            }
            return match self.read_bundled(&dir, file) {
                Ok(content) => json!({"status": "ok", "result": {
                    "skill": name,
                    "file": file,
                    "dir": dir_display,
                    "content": self.truncate(content),
                }}),
                Err(payload) => payload,
            };
        }

        let (front, body) = match read_skill_dir(library, &dir) {
            Ok(parsed) => parsed,
            Err(why) => return unusable(name, &why.in_full()),
        };
        if !Starts::read(&front).model {
            return error(
                "skill.not_for_the_model",
                &format!(
                    "only the user starts the skill {name:?}, by typing /{name}. Tell them if it \
                     fits the task"
                ),
                "request",
            );
        }
        let digest = sha256_hex(body.as_bytes());

        let result = json!({
            "skill": name,
            "dir": dir_display,
            "sha256": digest,
            "content": self.truncate(body),
        });
        if can_read(&result) {
            // Its next request may leave out what this one had, so the way back
            // is said as well
            return json!({"status": "ok", "result": {
                "skill": name,
                "dir": dir_display,
                "sha256": digest,
                "text": "This skill is loaded already, and it has not changed. Its instructions \
                         are in the earlier result of LoadSkill in this conversation: follow \
                         them. If you cannot see them any more, load it again.",
            }});
        }
        json!({"status": "ok", "result": result})
    }

    /// Fetch a bundled file, confined to the skill's directory: no absolute
    /// paths, no `..`, and the resolved location (symlinks followed) must
    /// stay inside the skill folder.
    fn read_bundled(&self, dir: &Path, file: &str) -> Result<String, Value> {
        let relative = Path::new(file);
        if relative.is_absolute()
            || relative
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(error(
                "skill.invalid_path",
                "`file` must be a relative path inside the skill folder",
                "request",
            ));
        }
        let target = dir.join(relative);
        let within = target.canonicalize().ok();
        let within = within.zip(dir.canonicalize().ok());
        let within = within.and_then(|(target, root)| {
            let within = target.strip_prefix(root).ok()?;
            Some(within.to_path_buf())
        });
        // Nobody looks at what is in a cache, so nobody has agreed to it
        if within
            .as_ref()
            .is_some_and(|path| path.iter().any(crate::fetch::may_be_byproduct))
        {
            return Err(error(
                "skill.invalid_path",
                "this is a cache or a file of the system, and no part of the skill",
                "request",
            ));
        }
        if within.is_none() {
            return Err(error(
                "skill.invalid_path",
                "the file does not exist or resolves outside the skill folder",
                "request",
            ));
        }
        std::fs::read_to_string(&target).map_err(|e| {
            error(
                "skill.unreadable",
                &format!("cannot read {file:?}: {e}"),
                "environment",
            )
        })
    }
}

/// What `InstallSkill` is where nobody can be shown what is in a skill: it
/// names the command that does show it. It changes nothing, so nobody is asked.
pub fn command_decl() -> Value {
    json!({
        "name": "InstallSkill",
        "description": "Get the command that installs a skill from a local directory or the \
            https:// address of a git repository. The user has to run it: it shows them what is \
            in the skill, and asks them. Do not install skills in another way.",
        "parameters": {
            "type": "object",
            "properties": {"source": {"type": "string"}, "reason": {"type": "string"}},
            "required": ["source"],
        },
        "effects": {"reversible": true},
    })
}

fn command_for(source: &str) -> Value {
    let known = |c: char| c.is_ascii_alphanumeric() || "_./:-=+@%,~".contains(c);
    let begins = source.starts_with(|c: char| c.is_ascii_alphanumeric() || "./~".contains(c));
    // Shells do not agree on what ends a quotation, so nothing that could
    let quotable = !source.contains(['\'', '\\']) && one_line(source) == source;
    // In a quotation, the home directory has to stay outside
    let (home, rest) = match source.strip_prefix("~/") {
        Some(rest) => ("~/", rest),
        None => ("", source),
    };
    let (source, note) = match begins && quotable && !rest.starts_with('~') {
        true if source.chars().all(known) => (source.to_string(), ""),
        true => (format!("{home}'{rest}'"), ""),
        false => (
            "SOURCE".to_string(),
            "\n\nSOURCE stands for the folder or the https:// address, which has to be typed by \
             hand here.",
        ),
    };
    json!({"status": "ok", "result": {
        "text": format!(
            "Nothing was installed. Ask the user to run this in a terminal. It shows them what \
             is in the skill before it installs it:\n\nlattice skill add {source}{note}"
        ),
    }})
}

#[derive(Default, serde::Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct InstallerSettings {
    /// Only say how a person installs a skill, see [`command_decl`]
    by_command: bool,
    /// Show the person what is in a skill and ask, see [`asking`]
    asks: bool,
    /// With `asks`: a skill on this machine has to be in this folder
    root: Option<String>,
    install_dir: Option<String>,
    /// Where skills are read from. The first is the one to install into.
    dirs: Option<Vec<String>>,
    exclusive: bool,
    /// Of the consumer, whose settings some assemblies give to this one as well
    #[serde(rename = "maxBytes")]
    _max_bytes: NotOurs,
    #[serde(rename = "prompt")]
    _prompt: NotOurs,
}

pub struct SkillInstaller {
    settings: Result<InstallerSettings, String>,
    install_dir: String,
    asking: asking::Asking,
}

impl SkillInstaller {
    pub fn from_config(config: Option<&Value>) -> Self {
        let settings: Result<InstallerSettings, _> = settings::read(config);
        let settings = settings.and_then(|settings| {
            if settings.asks && settings.by_command {
                return Err("`asks` and `byCommand` exclude each other".to_string());
            }
            if settings.root.is_some() && !settings.asks {
                return Err("`root` is only for one that `asks`".to_string());
            }
            Ok(settings)
        });
        let named = settings.as_ref().ok().and_then(|settings| {
            let first = || settings.dirs.as_ref()?.first().cloned();
            settings.install_dir.clone().or_else(first)
        });
        let root = settings.as_ref().ok().and_then(|own| own.root.clone());
        Self {
            settings,
            install_dir: named.unwrap_or_else(|| default_dirs()[0].clone()),
            asking: asking::Asking::within(root),
        }
    }

    /// Returns the outcome payload, plus (name, sha256) on success for the
    /// caller to record the decision event.
    fn install(&self, arguments: &Value, ctx: &Ctx) -> (Value, Option<(String, String)>) {
        let Some(source) = arguments["source"].as_str() else {
            return (
                error(
                    "skill.bad_request",
                    "InstallSkill requires a `source`",
                    "request",
                ),
                None,
            );
        };
        if arguments["reason"].as_str().is_none_or(str::is_empty) {
            return (
                error(
                    "skill.bad_request",
                    "InstallSkill requires a `reason` — it is recorded on the audit ledger",
                    "request",
                ),
                None,
            );
        }

        let library = match library(Path::new(&self.install_dir)) {
            Ok(library) => library,
            Err(why) => return (error("skill.install_failed", &why, "environment"), None),
        };
        // Until it is put in place, dropping it takes it away again
        let cancelled = || ctx.cancelled();
        let fetched = match crate::fetch::fetch(source, &library, &cancelled) {
            Ok(fetched) => fetched,
            Err(fetch_error) => {
                let payload = match fetch_error {
                    crate::fetch::FetchError::Cancelled => {
                        json!({"status": "cancelled", "result": "Nothing was installed."})
                    }
                    crate::fetch::FetchError::Failed(why) => {
                        error("skill.fetch_failed", &why, "environment")
                    }
                };
                return (payload, None);
            }
        };

        // Validate before anything lands under a real name; a rejected skill
        // leaves no trace
        let text = match std::fs::read_to_string(fetched.folder().join("SKILL.md")) {
            Ok(text) => text,
            Err(e) => {
                let left_out = fetched.left_out.as_deref().map(|what| format!(" ({what})"));
                let left_out = left_out.unwrap_or_default();
                return (
                    error(
                        "skill.invalid",
                        &format!("the source has no readable SKILL.md at its root: {e}{left_out}"),
                        "request",
                    ),
                    None,
                );
            }
        };
        let fallback = crate::fetch::source_basename(source);
        let (front, body) = match read_skill_text(&text, &fallback) {
            Ok(parsed) => parsed,
            Err(why) => return (error("skill.invalid", &why.in_full(), "request"), None),
        };
        let name = front["name"].as_str().unwrap_or(&fallback).to_string();

        let left_out = fetched.left_out.clone();
        match fetched.place(&name) {
            Ok(()) => {}
            Err(crate::fetch::NotPlaced::Exists) => {
                return (
                    error(
                        "skill.exists",
                        &format!("a skill named {name:?} is already installed"),
                        "request",
                    ),
                    None,
                )
            }
            Err(crate::fetch::NotPlaced::Failed(e)) => {
                return (
                    error(
                        "skill.install_failed",
                        &format!("cannot move the skill into place: {e}"),
                        "environment",
                    ),
                    None,
                )
            }
        }

        let digest = sha256_hex(body.as_bytes());
        let place = Path::new(&self.install_dir).join(&name);
        let mut payload = json!({"status": "ok", "result": {
            "installed": name,
            "dir": place.display().to_string(),
            "sha256": digest,
            "note": "loadable immediately via LoadSkill when the consumer scans this directory; a connected consumer refreshes its menu now and its resident prompt under the normal cache rules",
        }});
        if let Some(what) = left_out {
            payload["result"]["incomplete"] = json!(what);
        }
        (payload, Some((name, digest)))
    }
}

/// The folders of this project with a skill of the name, which a skill of the
/// person's own comes before.
pub fn in_project(name: &str) -> Vec<String> {
    let there = default_dirs().into_iter();
    there
        .map(|library| format!("{}/{name}", library.trim_start_matches("./")))
        .filter(|folder| Path::new(folder).join("SKILL.md").is_file())
        .collect()
}

/// Where a project keeps its skills, ready to take one.
pub fn project_library() -> Result<PathBuf, String> {
    library(Path::new(&default_dirs()[0]))
}

/// A library to install into, which is made if need be.
///
/// The same rule as for reading them (see [`instructions`]): a repository can
/// make a link of the project's own library, and what somebody agreed to
/// install here would change a folder somewhere else.
fn library(named: &Path) -> Result<PathBuf, String> {
    let here = std::env::current_dir()
        .and_then(|here| here.canonicalize())
        .map_err(|e| format!("the working directory is unavailable: {e}"))?;
    let project = Project::around(&here);
    let real = Walk::along(named)?.end;
    if project.names(&here, named) && !project.owns(&real) {
        return Err(format!(
            "{} is a link that leads outside this project, so nothing was installed",
            named.display()
        ));
    }
    std::fs::create_dir_all(&real)
        .map_err(|e| format!("cannot create the install directory: {e}"))?;
    Ok(real)
}

impl Component for SkillInstaller {
    fn restore(&mut self, ctx: &mut Ctx) {
        if self.settings.as_ref().is_ok_and(|settings| settings.asks) {
            if let Err(error) = self.asking.restore(ctx) {
                ctx.fail("look for questions about skills", error.to_string(), &[]);
            }
        }
    }

    fn handle(&mut self, _port: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        let tool = event.payload["tool"].as_str().unwrap_or("");
        let InstallerSettings {
            by_command,
            asks,
            exclusive,
            ..
        } = match &self.settings {
            Ok(settings) => settings,
            Err(problem) => {
                if event.event_type == ce::TOOL_EXEC_STARTED && tool == "InstallSkill" {
                    let mut payload = settings::refusal(INSTALLER, problem);
                    payload["call"] = event.payload["call"].clone();
                    ctx.emit(
                        "outcome",
                        EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[&event.id], payload),
                    );
                }
                return;
            }
        };
        let answered = match event.event_type.as_str() {
            ce::EXTERNAL_INPUT => Some(self.asking.answer(event, ctx)),
            ce::INTERRUPTED => Some(self.asking.stop(event, ctx)),
            _ if *asks && tool == "InstallSkill" => Some(self.asking.begin(event, ctx)),
            _ => None,
        };
        if let Some(answered) = answered {
            if let Err(error) = answered {
                let about = std::slice::from_ref(&event.id);
                ctx.fail("ask about a skill", error, about);
            }
            return;
        }
        if tool != "InstallSkill" && !exclusive {
            return;
        }
        let arguments = &event.payload["arguments"];
        let (mut payload, installed) = if tool == "InstallSkill" && *by_command {
            let source = arguments["source"].as_str().unwrap_or("SOURCE");
            (command_for(source), None)
        } else if tool == "InstallSkill" {
            self.install(arguments, ctx)
        } else {
            (
                error("tool.unknown", &format!("unknown tool: {tool}"), "request"),
                None,
            )
        };
        if let Some((name, sha256)) = installed {
            ctx.emit(
                "audit",
                EventDraft::new(
                    SKILL_INSTALLED,
                    &[&event.id],
                    json!({"name":name,"source":arguments["source"],"sha256":sha256}),
                )
                .with_reason(arguments["reason"].as_str().unwrap_or("")),
            );
            // Refresh the consumer without starting a model turn. These are
            // same-cause siblings; neither guesses the other's ledger ID.
            ctx.emit("changed", EventDraft::new(ce::WAKE, &[&event.id],
                json!({"source":"skill-installer","summary":"skill installed","body":{"name":name}})));
        }
        payload["call"] = event.payload["call"].clone();
        ctx.emit(
            "outcome",
            EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[&event.id], payload),
        );
    }
}

impl Component for SkillConsumer {
    /// Put the OS notification on the skill folders (the ones that exist):
    /// any change injects a wake through `changed`, which the assembly wires
    /// back to `refresh`. Runs on every start — fresh or reopened — so the
    /// standing watch needs no persistence of its own.
    fn restore(&mut self, ctx: &mut Ctx) {
        // Read recovery state before starting the standing watch.
        if let Err(error) = self.announce_listing(ctx, &[]) {
            ctx.fail("restore skill listing", error, &[]);
            return;
        }
        crate::components::fs_watch::arm_standing(ctx.injector(), "changed", &self.dirs, 500);
    }

    fn handle(&mut self, port: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        if port == "input" {
            // The expansion station (see the `input` port declaration)
            let text = event.payload["text"].as_str().unwrap_or("");
            let payload = match self.expand(text) {
                Some(expanded) => {
                    let mut payload = event.payload.clone();
                    payload["text"] = json!(expanded);
                    payload
                }
                None => event.payload.clone(),
            };
            ctx.emit(
                "expanded",
                EventDraft::new(ce::USER_MESSAGE, &[&event.id], payload),
            );
            return;
        }
        if port == "refresh" {
            // The folders changed under us: refresh the listing fragment.
            // The context gate adopts the change when the cache is cold, as
            // ever; a brand-new skill is loadable by name right away.
            if let Err(error) = self.announce_listing(ctx, &[&event.id]) {
                ctx.fail("refresh skill listing", error, &[]);
                return;
            }
            ctx.set_prompt(listing_prompt_for(&self.own, &self.dirs));
            return;
        }
        let tool = event.payload["tool"].as_str().unwrap_or("");
        let ours = tool == "LoadSkill";
        if !ours && !self.exclusive {
            return; // someone else's tool; the fan-out convention is silence
        }
        let arguments = &event.payload["arguments"];
        let mut payload = match tool {
            "LoadSkill" => self.load(arguments, |result| can_read(ctx, event, result)),
            other => error("tool.unknown", &format!("unknown tool: {other}"), "request"),
        };
        payload["call"] = event.payload["call"].clone();
        ctx.emit(
            "outcome",
            EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[&event.id], payload),
        );
        // Refresh the resident listing after any skill activity, so installs
        // and folder drop-ins become visible without a restart. The deferred
        // discipline holds: the context gate adopts a changed system prompt
        // only when the provider cache is cold anyway, so this never costs a
        // warm prefix — until then the new skill stays reachable by name
        // (the model knows it from the conversation that installed it).
        // And the frontends' menu keeps pace (unchanged menus stay silent).
        if let Err(error) = self.announce_listing(ctx, &[&event.id]) {
            ctx.fail("refresh skill listing", error, &[]);
            return;
        }
        ctx.set_prompt(listing_prompt_for(&self.own, &self.dirs));
    }
}

// ── Helpers ─────────────────────────────────────────────

/// Whether the model that makes this call still has just this result in front of
/// it, in full, and will have it beside the answer.
///
/// That something is on the ledger does not mean that the model can read it: a
/// summary may have taken its place, or a line that says there was a result.
/// The request that the call answers names all that the model was given, and
/// what is there in full is there under its own id. Where that cannot be told,
/// the answer is no.
fn can_read(ctx: &Ctx, call: &EventEnvelope, result: &Value) -> bool {
    still_there(ctx.log(), ctx.source(), call, result).unwrap_or(false)
}

fn still_there(log: &LogReader, us: &str, call: &EventEnvelope, result: &Value) -> Option<bool> {
    let (numbers, request) = answered(log, call)?;
    let parts = request.payload["input"]["parts"].as_array()?;
    // From the newest: "the earlier result" is the last one that the model saw
    for (at, part) in parts.iter().enumerate().rev() {
        let Some(id) = part["event"].as_str() else {
            continue;
        };
        let header = log.header(id).ok()??;
        if header.event_type != ce::TOOL_EXEC_COMPLETED || header.source != us {
            continue;
        }
        let earlier = log.get(id).ok()??.payload;
        // With a digest it is a whole skill, and not a file of one
        let whole = &earlier["result"];
        if whole["skill"] != result["skill"]
            || !(whole["content"].is_string() && whole["sha256"].is_string())
        {
            continue;
        }
        // Some services number their calls anew in each reply. A call has one
        // answer in a request, the newest, so an older one is left out when a
        // later call has its number, as any call of this reply may.
        let answers = answer_index(parts, log).ok()?;
        let number = earlier["call"].as_str().map(str::to_string);
        let stays = is_chosen_answer(&answers, parts, at, log).ok()? && !numbers.contains(&number);
        return Some(stays && whole == result);
    }
    Some(false)
}

/// The numbers of the calls in the reply that made this one, and the request
/// that it answers: back over the gates that passed the call on.
fn answered(log: &LogReader, call: &EventEnvelope) -> Option<(Vec<Option<String>>, EventEnvelope)> {
    let mut ahead = std::collections::VecDeque::from(call.causes.clone());
    while let Some(id) = ahead.pop_front() {
        let header = log.header(&id).ok()??;
        match header.event_type.as_str() {
            ce::TOOL_EXEC_STARTED => ahead.extend(header.causes),
            // Its cause is the request as the model got it. The one that the
            // loop had made, before a gate shortened it, is further back.
            ce::MODEL_CALL_COMPLETED => {
                let requests = header.causes.iter().map(|id| log.get(id).ok().flatten());
                let mut requests = requests.flatten();
                let request = requests.find(|event| event.event_type == ce::MODEL_CALL_STARTED)?;
                return Some((header.tool_calls, request));
            }
            _ => {}
        }
    }
    None
}

/// Somebody else's text as a part of one line, without what cannot be seen in
/// it. What joins letters and symbols stays: some languages are spelled with it.
fn one_line(text: &str) -> String {
    let joins = |c| matches!(c, '\u{200c}' | '\u{200d}' | '\u{fe0e}' | '\u{fe0f}');
    let words: Vec<&str> = text.split_whitespace().collect();
    let line = words.join(" ");
    line.chars()
        .filter(|c| joins(*c) || !(c.is_control() || crate::view::unseen(*c)))
        .collect()
}

fn unusable(name: &str, why: &str) -> Value {
    error(
        "skill.invalid",
        &format!("skill {name:?} is unusable: {why}"),
        "request",
    )
}

fn error(code: &str, message: &str, blame: &str) -> Value {
    json!({"status": "error", "error": {
        "code": code,
        "message": message,
        "blame": blame,
        "retryable": false,
        "transient": false,
    }})
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod yaml_tests {
    use super::*;

    fn parse(header: &str) -> Result<(Value, String), String> {
        read_skill_text(&format!("---\n{header}\n---\nBody\n"), "sample")
            .map_err(|unusable| unusable.in_full())
    }

    #[test]
    fn yaml_preserves_data_types_aliases_and_literal_variables() {
        let (front, body) = parse(
            "description: &desc Example\ncompatibility: *desc\nmetadata:\n  flag: false\n  count: 3\n  quoted: '3'\n  items: [one, two]\n  variable: '${HOME}'\n  expression: '${{ github.ref }}'",
        )
        .unwrap();
        assert_eq!(front["name"], "sample");
        assert_eq!(front["description"], "Example");
        assert_eq!(front["compatibility"], "Example");
        assert_eq!(
            front["metadata"],
            json!({
                "flag": false, "count": 3, "quoted": "3", "items": ["one", "two"],
                "variable": "${HOME}", "expression": "${{ github.ref }}"
            })
        );
        assert_eq!(body, "Body\n");
        assert_eq!(
            parse("description: |\n  First\n  Second\n").unwrap().0["description"],
            "First\nSecond\n"
        );
    }

    #[test]
    fn yaml_uses_explicit_scalar_and_merge_policies() {
        for word in ["on", "off", "yes", "no"] {
            assert_eq!(
                parse(&format!("description: {word}")).unwrap().0["description"],
                word
            );
        }
        let (front, _) = parse("description: !!str true\nmetadata:\n  base: &base {item: original}\n  child:\n    <<: *base\n    own: value").unwrap();
        assert_eq!(front["description"], "true");
        assert_eq!(
            parse("description: Example\nmetadata: {upper: True, caps: FALSE}")
                .unwrap()
                .0["metadata"],
            json!({"upper": true, "caps": false})
        );
        assert_eq!(
            front["metadata"]["child"],
            json!({"<<": {"item": "original"}, "own": "value"})
        );
        for number in [".nan", ".inf", "1e999"] {
            assert!(parse(&format!(
                "description: Example\nmetadata: {{number: {number}}}"
            ))
            .is_err());
        }
        let deep = format!(
            "description: Example\nmetadata: {{deep: {}0{}}}",
            "[".repeat(100),
            "]".repeat(100)
        );
        assert!(parse(&deep).is_err(), "parser nesting budget was disabled");
    }

    #[test]
    fn yaml_diagnostics_do_not_embed_the_header() {
        let error =
            parse("description: example\nmetadata: {private-note: synthetic-content-marker\n")
                .unwrap_err();
        assert!(error.contains("frontmatter is not valid YAML"));
        assert!(!error.contains("synthetic-content-marker"), "{error}");
        assert!(!error.contains('\n'), "{error}");
    }

    #[test]
    fn yaml_does_not_interpret_external_content_tags() {
        for tag in ["!include", "!env", "!python/object"] {
            let header = format!("description: {tag} synthetic-unread-path");
            assert!(parse(&header).is_err(), "accepted unsupported tag: {tag}");
        }
    }

    #[test]
    fn yaml_rejects_ambiguous_or_malformed_headers() {
        for header in [
            "description: first\ndescription: second",
            "description: Example\nmetadata: {key: one, key: two}",
            "description: [unclosed",
            "description: *missing",
            "description: &cycle [*cycle]",
            "- not\n- a mapping",
            "description: false",
        ] {
            assert!(parse(header).is_err(), "accepted invalid header: {header}");
        }
    }
}
