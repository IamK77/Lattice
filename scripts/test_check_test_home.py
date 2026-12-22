import contextlib
import io
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

import check_test_home


class CheckTestHomeTest(unittest.TestCase):
    def check(self, code):
        """Run Python `code` as the checked command; `lattice` is ~/.lattice."""
        prelude = "import os, pathlib; lattice = pathlib.Path(os.environ['HOME'], '.lattice')\n"
        errors = io.StringIO()
        with tempfile.TemporaryDirectory() as directory, contextlib.redirect_stderr(errors):
            status = check_test_home.run([sys.executable, "-c", prelude + code], Path(directory))
        return int(status), errors.getvalue()

    def test_a_command_that_reads_nothing_passes(self):
        self.assertEqual(self.check("pass"), (0, ""))

    def test_asking_whether_a_file_exists_goes_unnoticed(self):
        self.assertEqual(self.check("assert (lattice / 'models.json').exists()"), (0, ""))

    def test_reading_any_default_file_fails_and_names_it(self):
        names = list(check_test_home.FILES)
        status, errors = self.check(f"for name in {names!r}: (lattice / name).read_text()")
        self.assertEqual(status, 1)
        for name in names:
            self.assertIn(f"~/.lattice/{name} was read\n", errors)
        status, errors = self.check("(lattice / 'models.json').read_text()")
        self.assertEqual(status, 1)
        self.assertEqual(errors.count(" was "), 1, errors)

    def test_listing_the_ledgers_fails(self):
        status, errors = self.check("os.listdir(lattice / 'ledgers')")
        self.assertEqual(status, 1)
        self.assertIn("~/.lattice/ledgers was read", errors)

    def test_adding_changing_or_removing_a_file_fails(self):
        for code, expected in (
            ("(lattice / 'ledgers/new.jsonl').write_text('x')", "~/.lattice/ledgers was changed"),
            ("(lattice / 'new').mkdir()", "~/.lattice was changed"),
            ("(lattice / 'trust.json').write_text('x')", "~/.lattice/trust.json was changed"),
            ("(lattice / 'trust.json').unlink()", "~/.lattice/trust.json was removed"),
        ):
            with self.subTest(code=code):
                status, errors = self.check(code)
                self.assertEqual(status, 1)
                self.assertIn(expected, errors)

    def test_the_command_keeps_its_own_failure_and_its_toolchain(self):
        self.assertEqual(self.check("raise SystemExit(7)")[0], 7)
        self.assertEqual(
            self.check("assert os.environ['CARGO_HOME'] and os.environ['RUSTUP_HOME']")[0], 0
        )

    def test_a_filesystem_that_hides_reads_is_an_error_not_a_pass(self):
        with tempfile.TemporaryDirectory() as directory:
            with mock.patch.object(check_test_home, "touched", return_value={}):
                with contextlib.redirect_stderr(io.StringIO()):
                    self.assertEqual(check_test_home.run(["true"], Path(directory)), 2)


if __name__ == "__main__":
    unittest.main()
