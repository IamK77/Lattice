use std::os::unix::fs::{symlink, PermissionsExt};

use super::*;

struct Here {
    _base: tempfile::TempDir,
    place: Place,
    source: PathBuf,
}

impl Here {
    fn new() -> Self {
        let base = tempfile::tempdir().unwrap();
        let place = Place(base.path().join("home/.lattice"));
        std::fs::create_dir_all(place.skills()).unwrap();
        let source = base.path().join("source");
        std::fs::create_dir(&source).unwrap();
        Self {
            _base: base,
            place,
            source,
        }
    }

    /// A file of the source.
    fn write(&self, path: &str, text: &str) {
        let path = self.source.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn skill(&self, folder: &str, front: &str, body: &str) {
        let path = Path::new(folder).join("SKILL.md");
        self.write(path.to_str().unwrap(), &format!("---\n{front}---\n{body}"));
    }

    fn seek(&self, path: Option<&str>) -> Result<Sought, String> {
        let source = self.source.display().to_string();
        seek(
            &self.place.skills(),
            &source,
            path,
            None,
            Reach::Anywhere,
            &|| false,
        )
    }

    fn one(&self, path: Option<&str>) -> Candidate {
        match self.seek(path) {
            Ok(Sought::One(candidate)) => *candidate,
            Ok(Sought::Several { folders, .. }) => panic!("several: {folders:?}"),
            Err(why) => panic!("{why}"),
        }
    }

    fn why(&self, path: Option<&str>) -> String {
        match self.seek(path) {
            Err(why) => why,
            Ok(_) => panic!("found"),
        }
    }

    fn there(&self) -> Vec<String> {
        let entries = std::fs::read_dir(self.place.skills()).unwrap();
        let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<_> = names.collect();
        names.sort();
        names
    }
}

#[test]
fn a_skill_is_shown_as_it_is_and_installed_as_it_was_shown() {
    let here = Here::new();
    here.skill(
        "",
        "name: review\ndescription: Reviews.\nhooks: {}\nallowed-tools: Read\n",
        "Do it. !`date`\n",
    );
    here.write("notes.md", "notes");
    here.write("tools/run", "#!/bin/sh\n");
    here.write("tools/diff.PY", "print()");
    here.write("tools/plain", "text");
    let plain = here.source.join("tools/plain");
    std::fs::set_permissions(plain, PermissionsExt::from_mode(0o755)).unwrap();
    symlink("notes.md", here.source.join("link")).unwrap();
    let found = here.one(None);
    assert_eq!(found.name, "review");
    assert!(found.text.ends_with("Do it. !`date`\n"));
    let files: Vec<_> = found
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.script))
        .collect();
    let expected = [
        ("SKILL.md", false),
        ("notes.md", false),
        ("tools/diff.PY", true),
        ("tools/plain", true),
        ("tools/run", true),
    ];
    assert_eq!(files, expected);
    assert_eq!(found.files[1].bytes, 5);
    let unsupported = found.unsupported.join("; ");
    for expected in ["`hooks`", "`allowed-tools`", "commands in the text"] {
        assert!(unsupported.contains(expected), "{unsupported}");
    }
    assert!(found.left_out.as_deref().unwrap().contains("link"));

    let agreed = found.installed().clone();
    install(&here.place, found).unwrap();
    assert_eq!(here.there(), ["review"]);
    let installed = installed(&here.place).unwrap();
    assert_eq!(installed["review"], agreed);
    assert_eq!(
        installed["review"].origin.source,
        here.source.display().to_string()
    );
    let folder = here.place.skills().join("review");
    assert_eq!(fingerprints(&folder).unwrap(), agreed.files);
}

#[test]
fn a_source_with_several_skills_names_them() {
    let here = Here::new();
    here.skill("skills/one", "description: x\n", "One.\n");
    let one = here.one(None);
    assert_eq!(
        (one.name.as_str(), one.origin.path.as_deref()),
        ("one", Some("skills/one"))
    );
    drop(one);
    here.skill("skills/two", "name: other\ndescription: x\n", "Two.\n");
    let Ok(Sought::Several { folders, more }) = here.seek(None) else {
        panic!("one was chosen");
    };
    assert_eq!(folders, ["skills/one", "skills/two"]);
    assert!(!more);
    // By its own name, whatever its folder is called
    assert_eq!(here.one(Some("skills/two")).name, "other");
    assert!(here.why(Some("skills")).contains("no SKILL.md"));
    assert!(here.why(Some("../source")).contains("no path within"));
    here.skill("", "name: whole\ndescription: x\n", "All.\n");
    assert_eq!(here.one(None).name, "whole");
    assert!(here.there().is_empty());
}

#[test]
fn what_cannot_be_a_skill_is_refused_and_leaves_nothing() {
    let here = Here::new();
    assert!(here.why(None).contains("there is no SKILL.md"));
    here.write("SKILL.md", "no frontmatter");
    assert!(here.why(None).contains("no YAML frontmatter"));
    for name in ["../out", "Upper", "a b", ".hidden", "\"a\\nb\""] {
        here.skill("", &format!("name: {name}\ndescription: x\n"), "");
        assert!(here.why(None).contains("`name` is not valid"), "{name}");
    }
    here.skill(
        "",
        "name: long\ndescription: x\n",
        &"x".repeat(LONGEST as usize),
    );
    assert!(here.why(None).contains("larger than 256 KiB"));
    std::fs::remove_file(here.source.join("SKILL.md")).unwrap();
    symlink("/etc/hosts", here.source.join("SKILL.md")).unwrap();
    assert!(here.why(None).contains("there is no SKILL.md"));
    let why = here.why(Some("."));
    assert!(why.contains("they are links"), "{why}");
    assert!(here.there().is_empty());
    assert!(installed(&here.place).unwrap().is_empty());
}

/// On a disk that takes both names for one, it would be found and then missed.
#[test]
fn the_instructions_are_in_a_file_of_exactly_that_name() {
    let here = Here::new();
    here.write("review/skill.md", "---\ndescription: x\n---\n");
    let why = here.why(Some("review"));
    assert!(why.contains("SKILL.md"), "{why}");
}

#[test]
fn a_skill_holds_no_more_than_somebody_can_look_at() {
    let here = Here::new();
    here.skill("", "name: review\ndescription: x\n", "");
    let large = std::fs::File::create(here.source.join("large")).unwrap();
    large.set_len(MOST.file + 1).unwrap();
    assert!(here.why(None).contains("a file in it is larger than 5 MiB"));
    std::fs::remove_file(here.source.join("large")).unwrap();
    for n in 0..MOST.entries {
        here.write(&n.to_string(), "");
    }
    assert!(here.why(None).contains("more than 1000 files"));
    let reference = seek(
        &here.place.skills(),
        &here.source.display().to_string(),
        None,
        Some("v1"),
        Reach::Anywhere,
        &|| false,
    );
    assert!(reference.is_err_and(|why| why.contains("no branches")));
}

#[test]
fn a_name_that_is_taken_is_not_replaced_by_installing() {
    let here = Here::new();
    let own = here.place.skills().join("review");
    std::fs::create_dir(&own).unwrap();
    std::fs::write(own.join("SKILL.md"), "mine").unwrap();
    here.skill("", "name: review\ndescription: x\n", "Theirs.\n");
    let why = install(&here.place, here.one(None)).unwrap_err();
    assert!(why.contains("already"), "{why}");
    assert_eq!(
        std::fs::read_to_string(own.join("SKILL.md")).unwrap(),
        "mine"
    );
    assert!(installed(&here.place).unwrap().is_empty());
    // Nor is it updated or removed: it is the person's own
    assert!(replace(&here.place, here.one(None)).is_err());
    assert!(!remove(&here.place, "review").unwrap());
    assert!(!remove(&here.place, "../skills").unwrap());
    assert!(own.join("SKILL.md").is_file());
}

/// Somebody can change the folder while the person reads.
#[test]
fn what_has_changed_since_it_was_shown_is_not_installed() {
    let here = Here::new();
    here.skill("", "name: review\ndescription: x\n", "As shown.\n");
    let changes: [&dyn Fn(&Path); 4] = [
        &|folder| std::fs::write(folder.join("SKILL.md"), "other").unwrap(),
        &|folder| std::fs::write(folder.join("new"), "").unwrap(),
        &|folder| symlink("SKILL.md", folder.join("link")).unwrap(),
        &|folder| {
            let mode = PermissionsExt::from_mode(0o755);
            std::fs::set_permissions(folder.join("SKILL.md"), mode).unwrap();
        },
    ];
    for change in changes {
        let found = here.one(None);
        change(&found.folder());
        assert!(install(&here.place, found).is_err());
        let found = here.one(None);
        change(&found.folder());
        assert!(hand_over(found).is_err());
        assert!(here.there().is_empty());
        assert!(installed(&here.place).unwrap().is_empty());
    }
}

#[test]
fn an_update_replaces_the_whole_skill_and_its_record() {
    let here = Here::new();
    here.skill("", "name: review\ndescription: x\n", "One.\n");
    here.write("old", "old");
    install(&here.place, here.one(None)).unwrap();
    let before = installed(&here.place).unwrap()["review"].files.clone();
    std::fs::remove_file(here.source.join("old")).unwrap();
    here.write("new", "new");
    here.skill("", "name: review\ndescription: x\n", "Two.\n");
    let found = here.one(None);
    let different = Differences::between(&before, &found.installed().files);
    assert_eq!(different.new, ["new"]);
    assert_eq!(different.changed, ["SKILL.md"]);
    assert_eq!(different.gone, ["old"]);
    // Also what the person did to it goes
    std::fs::write(here.place.skills().join("review/mine"), "").unwrap();
    let other = here.one(None);
    std::fs::write(other.folder().join("SKILL.md"), "other").unwrap();
    assert!(replace(&here.place, other).is_err());
    replace(&here.place, found).unwrap();
    let folder = here.place.skills().join("review");
    let now = fingerprints(&folder).unwrap();
    assert_eq!(now.keys().collect::<Vec<_>>(), ["SKILL.md", "new"]);
    assert_eq!(installed(&here.place).unwrap()["review"].files, now);
    assert_eq!(here.there(), ["review"]);
    assert!(Differences::between(&now, &now).is_empty());

    assert!(remove(&here.place, "review").unwrap());
    assert!(here.there().is_empty());
    assert!(installed(&here.place).unwrap().is_empty());
    assert!(!remove(&here.place, "review").unwrap());
}

/// As when Lattice is killed right after the record was written.
#[test]
fn a_record_without_a_folder_can_be_removed_or_filled_again() {
    let here = Here::new();
    here.skill("", "name: review\ndescription: x\n", "One.\n");
    install(&here.place, here.one(None)).unwrap();
    std::fs::remove_dir_all(here.place.skills().join("review")).unwrap();
    replace(&here.place, here.one(None)).unwrap();
    assert_eq!(here.there(), ["review"]);
    std::fs::remove_dir_all(here.place.skills().join("review")).unwrap();
    install(&here.place, here.one(None)).unwrap();
    std::fs::remove_dir_all(here.place.skills().join("review")).unwrap();
    assert!(remove(&here.place, "review").unwrap());
}

#[test]
fn a_record_that_cannot_be_read_is_left_alone() {
    let here = Here::new();
    here.skill("", "name: review\ndescription: x\n", "One.\n");
    for text in ["{", "[]", r#"{"v": 2, "skills": {}}"#, r#"{"v": 1}"#] {
        std::fs::write(here.place.record(), text).unwrap();
        assert!(installed(&here.place).is_err(), "{text}");
        assert!(install(&here.place, here.one(None)).is_err(), "{text}");
        assert_eq!(std::fs::read_to_string(here.place.record()).unwrap(), text);
        assert!(here.there().is_empty());
    }
}

#[test]
fn installations_at_the_same_time_leave_one_whole_skill() {
    let here = Here::new();
    here.skill("", "name: review\ndescription: x\n", "Text.\n");
    let done: usize = std::thread::scope(|scope| {
        let tries: Vec<_> = (0..6)
            .map(|_| scope.spawn(|| install(&here.place, here.one(None)).is_ok()))
            .collect();
        tries
            .into_iter()
            .map(|one| usize::from(one.join().unwrap()))
            .sum()
    });
    assert_eq!(done, 1);
    assert_eq!(here.there(), ["review"]);
    let record = installed(&here.place).unwrap();
    let now = fingerprints(&here.place.skills().join("review")).unwrap();
    assert_eq!(record["review"].files, now);
}

/// Each of them reads the record, adds to it and writes it.
#[test]
fn installing_several_at_the_same_time_loses_no_record() {
    let here = Here::new();
    let names: Vec<_> = (0..12).map(|n| format!("skill-{n:02}")).collect();
    for name in &names {
        here.skill(name, &format!("name: {name}\ndescription: x\n"), "");
    }
    std::thread::scope(|scope| {
        for name in &names {
            scope.spawn(|| install(&here.place, here.one(Some(name))).unwrap());
        }
    });
    let records: Vec<_> = installed(&here.place).unwrap().into_keys().collect();
    assert_eq!(records, names);
    assert_eq!(here.there(), names);
}
