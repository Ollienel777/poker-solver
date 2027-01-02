"""The scripts parse as Python 3.9, the `python3` of Amazon Linux 2023, which the instance runs."""

import ast
import unittest

import _paths


class CompatTest(unittest.TestCase):
    def test_every_script_parses_as_python_3_9(self):
        scripts = sorted(_paths.AWS.glob("*.py")) + sorted(_paths.INSTANCE.glob("*.py"))
        self.assertGreater(len(scripts), 5)
        for script in scripts:
            with self.subTest(script=script.name):
                ast.parse(script.read_text(), filename=str(script), feature_version=(3, 9))

    def test_the_user_data_has_unix_line_ends(self):
        self.assertNotIn(b"\r", (_paths.INSTANCE / "user-data.sh").read_bytes())


if __name__ == "__main__":
    unittest.main()
