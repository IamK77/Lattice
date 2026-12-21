from copy import deepcopy
from datetime import date
import io
import os
from pathlib import Path
import tomllib
import unittest
from unittest import mock

import check_advisories
from check_advisories import errors, report, warnings


class AdvisoryTests(unittest.TestCase):
    def setUp(self):
        self.config = {"advisories": {"ignore": [{"id": "RUSTSEC-2024-0001", "reason": "upstream migration"}]}}
        self.records = [{"id": "RUSTSEC-2024-0001", "package": "example", "version": "1.0.0", "owner": "maintainer", "reason": "upstream migration", "expires": "2026-10-28"}]
        self.packages = [{"name": "example", "version": "1.0.0"}]
        self.today = date(2026, 10, 27)

    def check(self, records=None):
        return errors(self.config, self.records if records is None else records, self.packages, self.today)

    def test_valid_and_expiry_boundary(self):
        self.assertEqual(self.check(), [])
        self.today = date(2026, 10, 28)
        self.assertTrue(self.check())
        self.today = date(2026, 10, 29)
        self.assertTrue(self.check())

    def test_records_must_match_ignores_and_current_lock(self):
        self.assertTrue(self.check([]))
        self.assertTrue(self.check(self.records + self.records))
        self.packages[0]["version"] = "1.0.1"
        self.assertTrue(self.check())

    def test_missing_review_information_is_rejected(self):
        for field in ["owner", "reason", "expires"]:
            records = deepcopy(self.records)
            records[0].pop(field)
            with self.subTest(field=field):
                self.assertTrue(self.check(records))
        self.records[0]["expires"] = "next month"
        self.assertTrue(self.check())


class ExpiryWarningTests(unittest.TestCase):
    def setUp(self):
        self.records = [{"id": "RUSTSEC-2024-0001", "expires": "2027-03-31"}]

    def notices(self, today):
        return warnings(self.records, today)

    def test_warning_window_boundaries(self):
        # 2027-03-01 is exactly 30 days before expiry.
        self.assertEqual(self.notices(date(2027, 2, 28)), [])
        self.assertEqual(len(self.notices(date(2027, 3, 1))), 1)
        self.assertIn("30 days left", self.notices(date(2027, 3, 1))[0])
        self.assertEqual(len(self.notices(date(2027, 3, 2))), 1)
        self.assertIn("1 day left", self.notices(date(2027, 3, 30))[0])

    def test_expired_exception_is_an_error_not_a_warning(self):
        self.assertEqual(self.notices(date(2027, 3, 31)), [])
        self.assertEqual(self.notices(date(2027, 4, 1)), [])

    def test_unreadable_expiry_is_left_to_errors(self):
        self.assertEqual(warnings([{"id": "A", "expires": "next month"}, {"id": "B"}], date(2027, 3, 30)), [])

    def test_each_expiring_exception_is_reported(self):
        self.records.append({"id": "RUSTSEC-2024-0002", "expires": "2027-06-30"})
        notices = self.notices(date(2027, 3, 15))
        self.assertEqual(len(notices), 1)
        self.assertTrue(notices[0].startswith("RUSTSEC-2024-0001:"))
        self.assertEqual(len(self.notices(date(2027, 3, 30))), 1)
        self.assertEqual(len(warnings(self.records, date(2027, 3, 15), days=200)), 2)

    def test_warnings_do_not_fail_the_check(self):
        out, err = io.StringIO(), io.StringIO()
        failed = report([], ["RUSTSEC-2024-0001: soon"], annotate=True, out=out, err=err)
        self.assertFalse(failed)
        self.assertIn("::warning title=Advisory exception expiring::RUSTSEC-2024-0001: soon", out.getvalue())
        self.assertIn("unexpired", out.getvalue())
        self.assertEqual(err.getvalue(), "")

    def test_plain_warning_outside_actions_and_errors_still_fail(self):
        out, err = io.StringIO(), io.StringIO()
        failed = report(["expired"], ["soon"], annotate=False, out=out, err=err)
        self.assertTrue(failed)
        self.assertIn("warning: soon", out.getvalue())
        self.assertNotIn("::warning", out.getvalue())
        self.assertIn("expired", err.getvalue())

    def test_annotations_follow_github_actions_environment(self):
        for value, annotate in (("true", True), ("false", False)):
            with self.subTest(value=value), mock.patch.dict(os.environ, {"GITHUB_ACTIONS": value}), \
                    mock.patch.object(check_advisories, "report", return_value=False) as reported:
                check_advisories.main()
                self.assertIs(reported.call_args.args[2], annotate)


class RepositoryPolicyTests(unittest.TestCase):
    def test_informational_advisories_cover_transitive_dependencies(self):
        root = Path(__file__).resolve().parents[1]
        config = tomllib.loads((root / "deny.toml").read_text())
        for category in ("unsound", "unmaintained"):
            with self.subTest(category=category):
                self.assertEqual(config["advisories"].get(category), "all")

    def test_locked_lru_has_the_iter_mut_fix(self):
        root = Path(__file__).resolve().parents[1]
        lock = tomllib.loads((root / "Cargo.lock").read_text())
        for package in lock["package"]:
            if package["name"] == "lru":
                version = tuple(map(int, package["version"].split(".")))
                self.assertGreaterEqual(version, (0, 16, 3), "RUSTSEC-2026-0002 must stay fixed")


if __name__ == "__main__":
    unittest.main()
