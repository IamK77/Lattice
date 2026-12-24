//! The skills that a person installed for all of their projects: folders in
//! `~/.lattice/skills`, with a record of each in `~/.lattice/skills.lock.json`.
//!
//! The record says where a skill is from and what each of its files was when
//! the person agreed to it. One that is different now is not used. A folder
//! without a record is one that the person made, and is theirs to change. What
//! Python or the Finder put beside the files they touch does not count: using a
//! skill would switch it off.
//!
//! The record is written before the folder gets its place. If that is cut
//! short, there is a record without a folder, and never an installed skill that
//! passes for one of the person's own.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::components::skill_library::{self, Starts};
pub use crate::fetch::Reach;
use crate::fetch::{self, FetchError, Fetched, Most, NotPlaced};
use crate::json_file::{self, Document};
use crate::view::printable;

#[cfg(all(test, unix))]
mod tests;

/// Raised when a field of the record changes its meaning or goes away.
const VERSION: u64 = 1;

/// The instructions of a skill can be this long. Nobody reads more before they
/// agree, and the model is not given more either.
pub const LONGEST: u64 = 256 << 10;

/// What one skill may hold. Whoever has to look at it cannot look at more.
const MOST: Most = Most {
    entries: 1000,
    bytes: 50 << 20,
    file: 5 << 20,
};

/// So many skills of one source are named to choose from.
const NAMED: usize = 50;

/// The person's directory for Lattice, `~/.lattice`.
#[derive(Clone, Debug)]
pub struct Place(pub PathBuf);

impl Place {
    pub fn of_person() -> Self {
        let home = std::env::var_os("HOME").unwrap_or_else(|| ".".into());
        Self(PathBuf::from(home).join(".lattice"))
    }

    pub fn skills(&self) -> PathBuf {
        self.0.join("skills")
    }

    pub fn record(&self) -> PathBuf {
        self.0.join("skills.lock.json")
    }
}

/// Where a skill is from, as it was asked for, and which one that was.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Origin {
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, rename = "ref", skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecord {
    pub sha256: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub executable: bool,
}

impl FileRecord {
    pub fn is_of(&self, content: &[u8]) -> bool {
        self.sha256 == format!("{:x}", Sha256::digest(content))
    }
}

pub type FileRecords = BTreeMap<String, FileRecord>;

/// What the person agreed to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Installed {
    #[serde(flatten)]
    pub origin: Origin,
    pub files: FileRecords,
}

/// A skill that was fetched and is not installed. Dropping it takes it away.
pub struct Candidate {
    pub name: String,
    pub origin: Origin,
    /// All of its `SKILL.md`
    pub text: String,
    pub files: Vec<Shown>,
    /// What it asks for that Lattice does not do, in our words
    pub unsupported: Vec<String>,
    /// What of the source did not come along
    pub left_out: Option<String>,
    /// Whether the model may start it, and whether the person may
    pub starts: Starts,
    installed: Installed,
    fetched: Fetched,
}

/// One file, for a person to look at before they agree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub path: String,
    pub bytes: u64,
    /// Whether it looks like something that can be run
    pub script: bool,
}

pub enum Sought {
    One(Box<Candidate>),
    /// The source has several, each named by its folder, and maybe more
    Several {
        folders: Vec<String>,
        more: bool,
    },
}

/// Get a skill from `source` into a folder of its own within `library`, which
/// has to exist. Nothing of it runs.
pub fn seek(
    library: &Path,
    source: &str,
    path: Option<&str>,
    reference: Option<&str>,
    reach: Reach,
    cancelled: &dyn Fn() -> bool,
) -> Result<Sought, String> {
    let said = |error: FetchError| match error {
        FetchError::Cancelled => "interrupted".to_string(),
        FetchError::Failed(why) => why,
    };
    let obtained = fetch::obtain(source, reference, reach, library, cancelled).map_err(said)?;
    let mut path = path.map(str::to_string);
    if path.is_none() {
        let folders = obtained.folders_with("SKILL.md", NAMED + 1, cancelled);
        let folders = folders.map_err(said)?;
        let names: Vec<_> = folders.iter().map(|path| path.to_string_lossy()).collect();
        match &names[..] {
            [] => return Err("there is no SKILL.md in it".to_string()),
            // The whole source is one skill, whatever else is in it
            [first, ..] if first.is_empty() => {}
            [only] => path = Some(only.to_string()),
            _ => {
                return Ok(Sought::Several {
                    folders: names.iter().take(NAMED).map(|n| n.to_string()).collect(),
                    more: names.len() > NAMED,
                })
            }
        }
    }
    let origin = Origin {
        // A folder has to be found again from anywhere
        source: match fetch::address(source) {
            Some(address) => address,
            None => std::path::absolute(source)
                .map_err(|error| error.to_string())?
                .display()
                .to_string(),
        },
        path: path.clone(),
        reference: reference.map(str::to_string),
        commit: obtained.commit.clone(),
    };
    let fetched = obtained
        .take(path.as_deref().map(Path::new), &MOST, cancelled)
        .map_err(said)?;
    candidate(origin, fetched).map(|one| Sought::One(Box::new(one)))
}

fn candidate(origin: Origin, fetched: Fetched) -> Result<Candidate, String> {
    let folder = fetched.folder();
    let left_out = fetched.left_out.clone();
    let missing = || match &left_out {
        Some(what) => format!("it has no SKILL.md that can be read ({what})"),
        None => "it has no SKILL.md that can be read".to_string(),
    };
    let about = folder.join("SKILL.md").metadata().map_err(|_| missing())?;
    if about.len() > LONGEST {
        return Err(format!(
            "its SKILL.md is larger than {} KiB. Nobody could read that before agreeing, and \
             the model would not get all of it",
            LONGEST >> 10
        ));
    }
    let text = std::fs::read_to_string(folder.join("SKILL.md"))
        .map_err(|error| format!("its SKILL.md cannot be read: {error}"))?;
    // Without a name of its own it has that of its folder
    let named = origin.path.as_deref().unwrap_or(&origin.source);
    let (name, front) = skill_library::identify(&text, &fetch::source_basename(named))?;
    let files = fingerprints(&folder)?;
    // A disk that ignores letter case finds "skill.md" as well, and another one
    // does not
    if !files.contains_key("SKILL.md") {
        return Err("its instructions have to be in a file called exactly SKILL.md".into());
    }
    let shown = files
        .iter()
        .map(|(path, file)| show(&folder, path, file.executable))
        .collect::<Result<_, _>>()?;
    let unsupported = unsupported(&front, &text, &files);
    Ok(Candidate {
        name,
        starts: Starts::read(&front),
        text,
        files: shown,
        unsupported,
        left_out,
        installed: Installed {
            origin: origin.clone(),
            files,
        },
        origin,
        fetched,
    })
}

impl Candidate {
    /// Where its files can be looked at until it is installed or dropped.
    pub fn folder(&self) -> PathBuf {
        self.fetched.folder()
    }

    /// All that is there of it until then.
    pub fn room(&self) -> PathBuf {
        self.fetched.room()
    }

    pub fn installed(&self) -> &Installed {
        &self.installed
    }
}

/// Install a skill for all projects. There must not be one of this name yet.
pub fn install(place: &Place, candidate: Candidate) -> Result<(), String> {
    let Candidate {
        name,
        installed,
        fetched,
        ..
    } = candidate;
    unchanged(&installed, &fetched)?;
    // Held until the folder has its place, or two could write for one name
    let mut records = Records::open(place)?;
    if place.skills().join(&name).symlink_metadata().is_ok() {
        return Err(format!("there is a skill {name:?} already"));
    }
    let before = records.all.insert(name.clone(), json!(installed));
    records.write()?;
    fetched.place(&name).map_err(|error| {
        match before {
            Some(before) => records.all.insert(name.clone(), before),
            None => records.all.remove(&name),
        };
        // Without its folder the record does no harm
        let _ = records.write();
        not_placed(&name, error)
    })
}

/// Put another version in the place of an installed skill.
pub fn replace(place: &Place, candidate: Candidate) -> Result<(), String> {
    let Candidate {
        name,
        installed,
        fetched,
        ..
    } = candidate;
    unchanged(&installed, &fetched)?;
    let mut records = Records::open(place)?;
    if !records.all.contains_key(&name) {
        return Err(format!("{name:?} was not installed with this command"));
    }
    records.all.insert(name.clone(), json!(installed));
    records.write()?;
    // With the old one out of the way, the new one gets its place whole
    fetched
        .set_aside(&name)
        .map_err(|error| format!("cannot move the old {name:?} away: {error}"))?;
    fetched
        .place(&name)
        .map_err(|error| not_placed(&name, error))
}

/// Copy a skill into a project's own library, which it belongs to from then on.
pub fn hand_over(candidate: Candidate) -> Result<(), String> {
    unchanged(&candidate.installed, &candidate.fetched)?;
    let name = candidate.name;
    let placed = candidate.fetched.place(&name);
    placed.map_err(|error| not_placed(&name, error))
}

/// Take away a skill that was installed, and say whether there was one.
pub fn remove(place: &Place, name: &str) -> Result<bool, String> {
    if !skill_library::is_skill_name(name) {
        return Ok(false);
    }
    let mut records = Records::open(place)?;
    if !records.all.contains_key(name) {
        return Ok(false);
    }
    // First the folder: without its record it would pass for the person's own
    let folder = place.skills().join(name);
    match std::fs::remove_dir_all(&folder) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!("cannot remove {}: {error}", folder.display()))
        }
        _ => {}
    }
    records.all.remove(name);
    records.write()?;
    Ok(true)
}

fn not_placed(name: &str, error: NotPlaced) -> String {
    match error {
        NotPlaced::Exists => format!("there is a skill {name:?} already"),
        NotPlaced::Failed(error) => format!("cannot put {name:?} in its place: {error}"),
    }
}

/// Whether what is about to be installed is still what was shown.
fn unchanged(installed: &Installed, fetched: &Fetched) -> Result<(), String> {
    let changed = "its files have changed since they were shown. Nothing was installed";
    for place in [fetched.room(), fetched.folder()] {
        match place.symlink_metadata() {
            Err(_) => {
                let why = "it waited too long for the answer, and was cleared away. Try again";
                return Err(why.into());
            }
            // Not a link: what is behind it would be cleared
            Ok(about) if !about.is_dir() => return Err(changed.into()),
            Ok(_) => {}
        }
    }
    // None was fetched, but whoever looked at the files may have left some
    clear_byproducts(&fetched.folder()).map_err(|error| error.to_string())?;
    match fingerprints(&fetched.folder())? == installed.files {
        true => Ok(()),
        false => Err(changed.into()),
    }
}

/// Take away what an installed skill is not looked at for. The Finder and Python
/// make such files, and what Python makes runs in place of a script.
fn clear_byproducts(folder: &Path) -> std::io::Result<()> {
    let mut ahead = vec![folder.to_path_buf()];
    while let Some(directory) = ahead.pop() {
        for entry in std::fs::read_dir(&directory)? {
            let entry = entry?;
            let is_folder = entry.file_type()?.is_dir();
            match (fetch::may_be_byproduct(&entry.file_name()), is_folder) {
                (true, true) => std::fs::remove_dir_all(entry.path())?,
                (true, false) => std::fs::remove_file(entry.path())?,
                (false, true) => ahead.push(entry.path()),
                (false, false) => {}
            }
        }
    }
    Ok(())
}

/// All that was installed, by name.
pub fn installed(place: &Place) -> Result<BTreeMap<String, Installed>, String> {
    let document = Document::read(&place.record())?;
    let read = |(name, record): (String, Value)| {
        let record = Installed::deserialize(record)
            .map_err(|error| format!("{}: {name}: {error}", document.shown))?;
        Ok((name, record))
    };
    records_of(&document)?.into_iter().map(read).collect()
}

fn records_of(document: &Document) -> Result<Map<String, Value>, String> {
    let fields = document.fields()?;
    if fields.is_empty() {
        return Ok(Map::new());
    }
    if fields.get("v") != Some(&json!(VERSION)) {
        return Err(format!(
            "{}: it was written by another version of Lattice",
            document.shown
        ));
    }
    match fields.get("skills") {
        Some(Value::Object(skills)) => Ok(skills.clone()),
        _ => Err(format!("{}: it has no `skills`", document.shown)),
    }
}

/// The record while it is changed. Nobody else can do that until this is
/// dropped.
struct Records {
    _lock: std::fs::File,
    place: Place,
    all: Map<String, Value>,
}

impl Records {
    fn open(place: &Place) -> Result<Self, String> {
        let lock = json_file::lock(&place.0, "skills.lock.json.lock")?;
        let all = records_of(&Document::read(&place.record())?)?;
        Ok(Self {
            _lock: lock,
            place: place.clone(),
            all,
        })
    }

    fn write(&self) -> Result<(), String> {
        let mut document = Document::read(&self.place.record())?;
        document.value = json!({"v": VERSION, "skills": self.all});
        document.write()
    }
}

/// How a skill is now, next to what was agreed to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Differences {
    pub new: Vec<String>,
    pub changed: Vec<String>,
    pub gone: Vec<String>,
}

impl Differences {
    pub fn between(before: &FileRecords, now: &FileRecords) -> Self {
        let only = |here: &FileRecords, there: &FileRecords| {
            let names = here.keys().filter(|name| !there.contains_key(*name));
            names.cloned().collect()
        };
        let changed = now
            .iter()
            .filter(|(name, file)| before.get(*name).is_some_and(|old| old != *file));
        Self {
            new: only(now, before),
            changed: changed.map(|(name, _)| name.clone()).collect(),
            gone: only(before, now),
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Every file in a skill, by its path in it, but for byproducts. What is no
/// regular file cannot be told apart from what it was, so there must be none.
pub fn fingerprints(folder: &Path) -> Result<FileRecords, String> {
    let mut files = FileRecords::new();
    let mut ahead = vec![folder.to_path_buf()];
    let cannot = |path: &Path, why: &dyn std::fmt::Display| {
        let path = path.strip_prefix(folder).unwrap_or(path).display();
        format!("{}: {why}", printable(&path.to_string()))
    };
    while let Some(directory) = ahead.pop() {
        let entries = std::fs::read_dir(&directory).map_err(|e| cannot(&directory, &e))?;
        for entry in entries {
            let entry = entry.map_err(|e| cannot(&directory, &e))?;
            let path = entry.path();
            if fetch::is_byproduct(&entry.file_name()) {
                continue;
            }
            let about = entry.metadata().map_err(|e| cannot(&path, &e))?;
            if about.is_dir() {
                ahead.push(path);
                continue;
            }
            if !about.is_file() {
                return Err(cannot(&path, &"it is a link or no regular file"));
            }
            let relative = path.strip_prefix(folder).ok().and_then(Path::to_str);
            let name = relative.ok_or_else(|| cannot(&path, &"its name is no Unicode text"))?;
            let record = FileRecord {
                sha256: digest(&path).map_err(|e| cannot(&path, &e))?,
                executable: is_executable(&about),
            };
            files.insert(name.to_string(), record);
        }
    }
    Ok(files)
}

fn digest(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut portion = vec![0; 64 << 10];
    loop {
        match file.read(&mut portion)? {
            0 => return Ok(format!("{:x}", hasher.finalize())),
            read => hasher.update(&portion[..read]),
        }
    }
}

#[cfg(unix)]
fn is_executable(about: &std::fs::Metadata) -> bool {
    std::os::unix::fs::PermissionsExt::mode(&about.permissions()) & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &std::fs::Metadata) -> bool {
    false
}

/// Whether the file at `path` in `folder` looks like something that can be run.
pub fn is_script(folder: &Path, path: &str) -> bool {
    let about = folder.join(path).symlink_metadata();
    let executable = about.is_ok_and(|about| about.is_file() && is_executable(&about));
    show(folder, path, executable).is_ok_and(|file| file.script)
}

/// The same for one that is not there any more, by what is on record of it.
pub fn was_script(path: &str, record: &FileRecord) -> bool {
    record.executable || has_script_ending(path)
}

fn has_script_ending(path: &str) -> bool {
    let extension = Path::new(path).extension().and_then(|end| end.to_str());
    extension.is_some_and(|end| SCRIPTS.contains(&end.to_ascii_lowercase().as_str()))
}

fn show(folder: &Path, path: &str, executable: bool) -> Result<Shown, String> {
    let cannot = |error: std::io::Error| format!("{}: {error}", printable(path));
    let at = folder.join(path);
    let mut beginning = [0; 2];
    let mut file = std::fs::File::open(&at).map_err(cannot)?;
    let read = file.read(&mut beginning).map_err(cannot)?;
    Ok(Shown {
        path: path.to_string(),
        bytes: file.metadata().map_err(cannot)?.len(),
        script: executable || has_script_ending(path) || beginning[..read] == *b"#!",
    })
}

/// Endings of files that a program runs.
const SCRIPTS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "fish",
    "py",
    "pyw",
    "pyc",
    "pyo",
    "pyz",
    "js",
    "mjs",
    "cjs",
    "ts",
    "mts",
    "rb",
    "pl",
    "php",
    "lua",
    "ps1",
    "bat",
    "cmd",
    "command",
    "scpt",
    "applescript",
    "swift",
    "go",
    "rs",
    "jar",
    "exe",
    "dll",
    "so",
    "dylib",
    "wasm",
    "awk",
    "tcl",
    "r",
    "jl",
];

/// The fields of a `SKILL.md` that Lattice knows, those included that it passes
/// over on purpose.
const KNOWN: &[&str] = &[
    "name",
    "description",
    "license",
    "compatibility",
    "metadata",
    "allowed-tools",
    "disable-model-invocation",
    "user-invocable",
];

fn unsupported(front: &Value, text: &str, files: &FileRecords) -> Vec<String> {
    // Ours first. There can be any number of the others, and not all are shown.
    let mut found = Vec::new();
    if front.get("allowed-tools").is_some() {
        found.push("`allowed-tools`: calls ask as they always do".to_string());
    }
    if text.contains("!`") {
        found.push("commands in the text (!`…`) that run when it is loaded".to_string());
    }
    if files.contains_key("agents/openai.yaml") {
        found.push("the settings for Codex in agents/openai.yaml".to_string());
    }
    for field in front.as_object().into_iter().flat_map(Map::keys) {
        if !KNOWN.contains(&field.as_str()) {
            found.push(format!(
                "the setting `{}`",
                printable(&field.replace('\n', " "))
            ));
        }
    }
    found
}
