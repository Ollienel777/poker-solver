"""The user data, run by bash with `aws` and `shutdown` of the test's making: the cap comes
first, and the instance shuts down however the script ends."""

import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

import _paths
import launch

BASH = shutil.which("bash")
# On Windows, `bash` may be WSL's launcher rather than Git's; only Git's runs this test.
USABLE = BASH is not None and "system32" not in BASH.lower()

FAKE_AWS = """#!/bin/bash
# `aws s3 cp s3://BUCKET/KEY FILE` copies from the fake S3; every call is recorded.
echo "aws $*" >> "$RECORD"
if [ "$1 $2" = "s3 cp" ] && [ "${3#s3://}" != "$3" ]; then
    cp "$FAKE_S3/${3#s3://}" "$4"
fi
"""

FAKE_SHUTDOWN = """#!/bin/bash
echo "shutdown $*" >> "$RECORD"
"""

# The scripts of the source's `aws/instance/`, standing in: each says it ran, with what.
STUB = """import os, sys
with open(os.environ["RECORD"], "a") as record:
    record.write("{name} " + " ".join(sys.argv[1:]) + "\\n")
sys.exit(int(os.environ.get("{code}", "0")))
"""


def posix(path: Path) -> str:
    """A path as bash takes it: `/c/Users/...` under Git's bash on Windows."""
    text = path.resolve().as_posix()
    if os.name == "nt" and len(text) > 1 and text[1] == ":":
        text = "/" + text[0].lower() + text[2:]
    return text


@unittest.skipUnless(USABLE, "needs bash")
class UserDataTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.dir = Path(folder.name)
        self.bin = self.dir / "bin"
        self.bin.mkdir()
        for name, text in (("aws", FAKE_AWS), ("shutdown", FAKE_SHUTDOWN)):
            path = self.bin / name
            path.write_bytes(text.encode())
            path.chmod(0o755)
        self.record = self.dir / "record.txt"
        self.s3 = self.dir / "s3"
        self.run_folder = self.s3 / "pk-solver-test" / "runs" / "a-test"
        self.run_folder.mkdir(parents=True)
        source = self.dir / "source"
        (source / "aws" / "instance").mkdir(parents=True)
        for name, code in (("runner", "RUNNER_EXIT"), ("watchdog", "_"), ("spot", "_")):
            (source / "aws" / "instance" / f"{name}.py").write_text(
                STUB.replace("{name}", name).replace("{code}", code))
        with tarfile.open(self.run_folder / "source.tar.gz", "w:gz") as archive:
            archive.add(source / "aws", arcname="aws")

    def run_user_data(self, runner_exit=0):
        values = {
            "BUCKET": "pk-solver-test",
            "RUN": "a-test",
            "REGION": "us-east-2",
            "WORK": posix(self.dir / "work"),
            "FLAGS": posix(self.dir / "flags"),
            "CAP_MINUTES": "195",
            "STOP_MINUTES": "10",
            "IDLE_MINUTES": "15",
        }
        script = self.dir / "user-data.sh"
        script.write_bytes(launch.render_user_data(launch.USER_DATA.read_text(), values).encode())
        env = dict(os.environ)
        env.update({
            # Git's bash takes a Windows PATH from a Windows parent and converts it.
            "PATH": str(self.bin) + os.pathsep + env["PATH"],
            # Both bash and the stubs' Python open the record by this name.
            "RECORD": str(self.record),
            "FAKE_S3": posix(self.s3),
            "RUNNER_EXIT": str(runner_exit),
        })
        result = subprocess.run([BASH, posix(script)], env=env, capture_output=True, text=True,
                                timeout=60)
        lines = self.record.read_text().splitlines() if self.record.exists() else []
        return result, lines

    def shutdowns(self, lines):
        return [line for line in lines if line.startswith("shutdown ")]

    def test_the_cap_comes_first_and_the_end_of_the_run_shuts_down(self):
        result, lines = self.run_user_data()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(lines[0].startswith("shutdown -h +195 "), lines)
        self.assertEqual(self.shutdowns(lines)[-1], "shutdown -h now pk-run: the user data ended")
        runner = next(line for line in lines if line.startswith("runner "))
        self.assertIn("--bucket pk-solver-test --run a-test", runner)
        watchdog = next(line for line in lines if line.startswith("watchdog "))
        self.assertIn("--cap-minutes 195 --stop-minutes 10 --idle-minutes 15", watchdog)
        self.assertIn("--bucket pk-solver-test --run a-test --work ", watchdog)
        self.assertTrue(any(line.startswith("spot ") for line in lines))
        # The boot log goes up before the shutdown.
        upload = next(i for i, line in enumerate(lines) if "-boot.log" in line)
        self.assertLess(upload, lines.index(self.shutdowns(lines)[-1]))

    def test_a_runner_that_fails_still_shuts_down(self):
        result, lines = self.run_user_data(runner_exit=1)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(len(self.shutdowns(lines)), 2)
        self.assertEqual(self.shutdowns(lines)[-1], "shutdown -h now pk-run: the user data ended")

    def test_a_source_that_cannot_be_fetched_shuts_down_before_anything_runs(self):
        (self.run_folder / "source.tar.gz").unlink()
        result, lines = self.run_user_data()
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(any(line.startswith(("runner ", "watchdog ", "spot ")) for line in lines))
        self.assertEqual(self.shutdowns(lines)[0].split()[:3], ["shutdown", "-h", "+195"])
        self.assertEqual(self.shutdowns(lines)[-1], "shutdown -h now pk-run: the user data ended")


if __name__ == "__main__":
    unittest.main()
