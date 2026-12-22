from copy import deepcopy
from pathlib import Path
import tomllib
import unittest

from release_plan import Version, propose, cargo_manifest, cargo_lock, changelog, left_out, prepare_files


class VersionTests(unittest.TestCase):
    def test_initial_explicit_and_maintenance_only_versions(self):
        self.assertEqual(propose("0.1.0", None, ["feat: initialize"]), "0.1.0")
        self.assertEqual(propose("2.0.0", "1.4.2", ["docs: explain migration"]), "2.0.0")
        self.assertIsNone(propose("1.4.2", "1.4.2", ["docs: improve help", "ci: pin actions"]))
        with self.assertRaises(ValueError):
            propose("1.4.1", "1.4.2", [])

    def test_bump_precedence_and_pre_one_breaking_changes(self):
        for messages, expected in [
            (["fix: handle missing paths"], "1.4.3"),
            (["perf: reduce allocations"], "1.4.3"),
            (["revert: restore the prior behavior"], "1.4.3"),
            (["fix: correct output", "feat: add a command"], "1.5.0"),
            (["feat!: replace the interface", "fix: correct output"], "2.0.0"),
            (["fix: correct the contract\n\nBREAKING CHANGE: migrate configuration"], "2.0.0"),
        ]:
            with self.subTest(messages=messages):
                self.assertEqual(propose("1.4.2", "1.4.2", messages), expected)
        self.assertEqual(propose("0.4.2", "0.4.2", ["feat!: replace the interface"]), "0.5.0")

    def test_invalid_or_prerelease_versions_are_explicitly_rejected(self):
        for value in ["v1.2.3", "01.2.3", "1.2", "1.2.3-rc.1", "1.2.3+build", "1.2.3\n", "1.2.3/next"]:
            with self.subTest(value=value), self.assertRaises(ValueError):
                Version.read(value)
        with self.assertRaises(ValueError):
            propose("1.0.0", "1.0.0", ["unclassified change"])


class ManifestTests(unittest.TestCase):
    def test_real_files_change_only_the_version_fields(self):
        root = Path(__file__).resolve().parent.parent
        names = ["Cargo.toml", "Cargo.lock", "CHANGELOG.md"]
        files = {name: (root / name).read_text() for name in names}
        original = deepcopy(files)
        updated = prepare_files(files, "2.4.7", [{"sha": "a" * 40, "message": "fix: verify packaging"}])
        self.assertEqual(files, original)
        cargo = tomllib.loads(files["Cargo.toml"])
        cargo["workspace"]["package"]["version"] = "2.4.7"
        self.assertEqual(tomllib.loads(updated["Cargo.toml"]), cargo)
        lock = tomllib.loads(files["Cargo.lock"])
        for package in lock["package"]:
            if "source" not in package:
                self.assertIn(package["name"], {"lattice", "lattice-core"})
                package["version"] = "2.4.7"
        self.assertEqual(tomllib.loads(updated["Cargo.lock"]), lock)
        self.assertEqual(set(updated), set(names))

    def test_package_section_is_not_confused_with_dependency_versions(self):
        manifest = '[workspace.package]\nversion = "1.0.0" # selected\n\n[package]\nname = "app"\nversion.workspace = true\n\n[dependencies.other]\nversion = "1.0.0"\n'
        result = cargo_manifest(manifest, "1.0.1")
        self.assertIn('version = "1.0.1" # selected', result)
        self.assertEqual(tomllib.loads(result)["dependencies"]["other"]["version"], "1.0.0")
        lock = 'version = 4\n\n[[package]]\nname = "app"\nversion = "1.0.0"\n\n[[package]]\nname = "app"\nversion = "1.0.0"\nsource = "registry+example"\n'
        result = tomllib.loads(cargo_lock(lock, ["app"], "1.0.1"))
        self.assertEqual([item["version"] for item in result["package"]], ["1.0.1", "1.0.0"])

    def test_every_local_crate_moves_to_the_release_version_together(self):
        lock = 'version = 4\n\n[[package]]\nname = "app"\nversion = "1.0.0"\n\n[[package]]\nname = "app-core"\nversion = "1.0.0"\n'
        result = tomllib.loads(cargo_lock(lock, {"app", "app-core"}, "1.0.1"))
        self.assertEqual([item["version"] for item in result["package"]], ["1.0.1", "1.0.1"])
        with self.assertRaisesRegex(ValueError, "exactly the local release packages"):
            cargo_lock(lock, {"app"}, "1.0.1")
        with self.assertRaisesRegex(ValueError, "share one version"):
            cargo_lock(lock.replace("1.0.0", "0.9.0", 1), {"app", "app-core"}, "1.0.1")
        with self.assertRaisesRegex(ValueError, "inherit the workspace version"):
            cargo_manifest('[workspace.package]\nversion = "1.0.0"\n\n[package]\nname = "app"\nversion = "1.0.0"\n', "1.0.1")


class ChangelogTests(unittest.TestCase):
    def test_curated_notes_and_past_releases_survive(self):
        past = '## [1.0.0]\n\nEarlier notes.\n'
        text = '# Changelog\n\n## [Unreleased]\n\n### Added\n\n- Curated detail.\n\n' + past
        result = changelog(text, "1.1.0", [
            {"sha": "a" * 40, "message": "feat(cli): add a command"},
            {"sha": "b" * 40, "message": "docs: explain the command"},
            {"sha": "c" * 40, "message": "fix!: require migration"},
        ])
        self.assertTrue(result.endswith(past))
        self.assertIn('## [Unreleased]\n\n## [1.1.0]', result)
        self.assertEqual(result.count('### Added'), 1)
        self.assertIn('- Curated detail.', result)
        # What was written for users is not mixed with commit subjects.
        self.assertNotIn('add a command', result)
        self.assertNotIn('### Breaking changes', result)

    def test_commit_subjects_fill_a_section_without_notes(self):
        commits = [
            {"sha": "a" * 40, "message": "feat(cli): add a command"},
            {"sha": "b" * 40, "message": "docs: explain the command"},
            {"sha": "c" * 40, "message": "fix!: require migration"},
        ]
        for empty in ['', '### Added\n\n### Fixed\n\n', '<!-- Write the\nnotes here. -->\n\n---\n\n']:
            with self.subTest(empty=empty):
                text = '# Changelog\n\n## [Unreleased]\n\n' + empty + '## [1.0.0]\n\nEarlier notes.\n'
                result = changelog(text, "1.1.0", commits)
                self.assertEqual(result.count('### Added'), 1)
                self.assertIn('- cli: add a command (aaaaaaaaaaaa).', result)
                self.assertIn('### Breaking changes', result)
                self.assertNotIn('explain the command', result)
                self.assertEqual(left_out(text, commits), [])

    def test_commits_that_curated_notes_replace_are_listed_for_review(self):
        text = '## [Unreleased]\n\nOne paragraph.\n\n## [1.0.0]\n\nEarlier notes.\n'
        self.assertEqual(left_out(text, [
            {"sha": "a" * 40, "message": "feat(cli): add a command\n\nDetails."},
            {"sha": "b" * 40, "message": "chore: tidy"},
            {"sha": "c" * 40, "message": "chore!: remove an interface"},
            {"sha": "d" * 40, "message": "fix: rename it\n\nBREAKING CHANGE: it has another name."},
        ]), [("feat(cli): add a command", "a" * 12, False), ("chore!: remove an interface", "c" * 12, True),
             ("fix: rename it", "d" * 12, True)])
        for notes in ['#123 is fixed.', '- One.', '    Indented.']:
            text = f'## [Unreleased]\n\n{notes}\n'
            self.assertEqual(len(left_out(text, [{"sha": "a" * 40, "message": "fix: it"}])), 1, notes)
        with self.assertRaisesRegex(ValueError, "Invalid release commit"):
            left_out(text, [{"sha": "a" * 40, "message": "no type"}])

    def test_missing_duplicate_or_empty_release_notes_are_rejected(self):
        for text in ['# Changelog', '## [Unreleased]\n', '## [Unreleased]\n\n## [1.0.0]\nold', '## [Unreleased]\n## [Unreleased]']:
            with self.subTest(text=text), self.assertRaises(ValueError):
                changelog(text, '1.0.0', [])


if __name__ == "__main__":
    unittest.main()
