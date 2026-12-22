//! Current filesystem facts for the configuration panel, read on demand.
//! These are not recovered conversation state or a startup snapshot.

use lattice::view::UserFiles;
use serde_json::{json, Value};

pub(super) struct ConfigSources {
    pub preferences: Value,
    pub prompt_overrides: usize,
    pub prompt_sections: usize,
    pub overlay_present: bool,
    pub grants: usize,
    pub ledgers: usize,
}

impl ConfigSources {
    /// Without files there is only what this build ships.
    pub fn read(files: Option<&UserFiles>) -> Self {
        let Some(files) = files else {
            return Self {
                preferences: json!({}),
                prompt_overrides: 0,
                prompt_sections: lattice::prompts::load(None).len(),
                overlay_present: false,
                grants: 0,
                ledgers: 0,
            };
        };
        let home = files.home.as_path();
        let preferences = match &files.preferences {
            Some(path) => lattice::preferences::load_from(path),
            None => json!({}),
        };
        let prompt_overrides = std::fs::read_dir(lattice::prompts::user_dir(home))
            .map(|d| {
                d.flatten()
                    .filter(|e| e.path().extension().is_some())
                    .count()
            })
            .unwrap_or(0);
        let prompt_sections = lattice::prompts::load(Some(home)).len();
        let overlay_present = home.join(".lattice").join("assembly.json").exists();
        let grants = std::fs::read_to_string(home.join(".lattice").join("trust.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|v| v["grants"].as_array().map(|a| a.len()))
            .unwrap_or(0);
        let ledgers = lattice::ledgers::all(home).len();
        Self {
            preferences,
            prompt_overrides,
            prompt_sections,
            overlay_present,
            grants,
            ledgers,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configuration_sources_are_current_reads_and_preserve_missing_file_fallbacks() {
        let home = tempfile::tempdir().unwrap();
        let files = UserFiles {
            home: home.path().to_path_buf(),
            preferences: Some(home.path().join("chosen-preferences.json")),
            catalog: None,
        };
        let first = ConfigSources::read(Some(&files));
        assert_eq!(first.preferences, json!({}));
        assert_eq!(first.prompt_overrides, 0);
        assert!(first.prompt_sections > 0);
        assert!(!first.overlay_present);
        assert_eq!(first.grants, 0);
        assert_eq!(first.ledgers, 0);
        let base = home.path().join(".lattice");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("assembly.json"), "{}").unwrap();
        std::fs::write(base.join("trust.json"), r#"{"grants":[{},{}]}"#).unwrap();
        let prompts = lattice::prompts::user_dir(home.path());
        std::fs::create_dir_all(&prompts).unwrap();
        std::fs::write(prompts.join("example.txt"), "example").unwrap();
        std::fs::write(prompts.join("extensionless"), "ignored").unwrap();
        std::fs::write(files.preferences.as_ref().unwrap(), r#"{"thinking":null}"#).unwrap();
        let next = ConfigSources::read(Some(&files));
        assert!(next.overlay_present);
        assert_eq!(next.grants, 2);
        assert_eq!(next.prompt_overrides, 1);
        assert!(next.preferences.get("thinking").is_some());
        for malformed in ["not json", r#"{"grants":3}"#] {
            std::fs::write(base.join("trust.json"), malformed).unwrap();
            assert_eq!(ConfigSources::read(Some(&files)).grants, 0);
        }
    }

    #[test]
    fn without_files_the_sources_are_only_what_this_build_ships() {
        let sources = ConfigSources::read(None);
        assert_eq!(sources.preferences, json!({}));
        assert_eq!(sources.prompt_overrides, 0);
        assert!(sources.prompt_sections > 0);
        assert!(!sources.overlay_present);
        assert_eq!(sources.grants, 0);
        assert_eq!(sources.ledgers, 0);
    }
}
