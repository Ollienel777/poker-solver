"""The user data, run by bash with `aws` and `shutdown` of the test's making: the cap comes
first, and the instance shuts down however the script ends."""

import os
import shlex
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
import unittest.mock
from pathlib import Path

import _paths
import launch
import runner
import spot
import watchdog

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
# With CAP_FAILS set, the cap's `shutdown -h +MINUTES` fails, as it would if systemd refused it.
if [ -n "${CAP_FAILS:-}" ] && [ "${2#+}" != "$2" ]; then
    exit 1
fi
"""

# The scripts of the source's `aws/instance/`, standing in: each says it ran, with what, and the
# watchdog writes its ready file, unless told to exit at once.
STUB = """import os, sys
with open(os.environ["RECORD"], "a") as record:
    record.write("{name} " + " ".join(sys.argv[1:]) + "\\n")
code = int(os.environ.get("{code}", "0"))
if code == 0 and "--ready" in sys.argv:
    open(sys.argv[sys.argv.index("--ready") + 1], "w").close()
sys.exit(code)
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
        for name, code in (("runner", "RUNNER_EXIT"), ("watchdog", "WATCHDOG_EXIT"),
                           ("spot", "SPOT_EXIT")):
            (source / "aws" / "instance" / f"{name}.py").write_text(
                STUB.replace("{name}", name).replace("{code}", code))
        with tarfile.open(self.run_folder / "source.tar.gz", "w:gz") as archive:
            archive.add(source / "aws", arcname="aws")

    def run_user_data(self, runner_exit=0, watchdog_exit=0, cap_fails=False):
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
            "WATCHDOG_EXIT": str(watchdog_exit),
            "CAP_FAILS": "1" if cap_fails else "",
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

    def test_a_watchdog_that_does_not_start_ends_the_instance_before_the_runner(self):
        # As a watchdog would that did not know an option the user data gave it.
        result, lines = self.run_user_data(watchdog_exit=2)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("the watchdog did not start", result.stderr)
        self.assertTrue(any(line.startswith("watchdog ") for line in lines))
        self.assertFalse(any(line.startswith(("runner ", "spot ")) for line in lines))
        self.assertEqual(self.shutdowns(lines)[-1], "shutdown -h now pk-run: the user data ended")
        self.assertTrue(any("-boot.log" in line for line in lines), "the boot log goes up")

    def test_a_cap_that_cannot_be_scheduled_ends_the_instance(self):
        result, lines = self.run_user_data(cap_fails=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(any(line.startswith(("runner ", "watchdog ", "spot ")) for line in lines))
        self.assertEqual(self.shutdowns(lines)[-1], "shutdown -h now pk-run: the user data ended")


class UserDataOptionsTest(unittest.TestCase):
    """What the user data passes each script, against that script's own parser: the two come
    from one commit, and must agree, or the script would exit at boot."""

    def commands(self):
        values = {"BUCKET": "pk-solver-test", "RUN": "a-test", "REGION": "us-east-2",
                  "WORK": "/opt/pk", "FLAGS": "/run/pk", "CAP_MINUTES": "195",
                  "STOP_MINUTES": "10", "IDLE_MINUTES": "15"}
        text = launch.render_user_data(launch.USER_DATA.read_text(), values)
        text = text.replace("\\\n", " ")
        for name, value in values.items():
            text = text.replace("$" + name, value)
        commands = {}
        for line in text.splitlines():
            if line.startswith("python3 "):
                words = shlex.split(line.strip().rstrip("&"))
                commands[words[1]] = words[2:]
        return commands

    def test_each_script_takes_every_option_the_user_data_gives_it(self):
        commands = self.commands()
        self.assertEqual(sorted(commands), ["runner.py", "spot.py", "watchdog.py"])
        for script, module in (("runner.py", runner), ("spot.py", spot),
                               ("watchdog.py", watchdog)):
            with self.subTest(script=script):
                module.parser().parse_args(commands[script])

    def test_the_watchdog_writes_its_ready_file_once_its_options_are_read(self):
        with tempfile.TemporaryDirectory() as folder:
            ready = Path(folder) / "flags" / "watchdog-up"
            argv = ["--cap-minutes", "60", "--stop-file", str(Path(folder) / "stop"),
                    "--flag", str(Path(folder) / "capped"), "--ready", str(ready)]
            with unittest.mock.patch.object(watchdog.Watchdog, "run", lambda dog: None):
                self.assertEqual(watchdog.main(argv), 0)
            self.assertTrue(ready.exists())


if __name__ == "__main__":
    unittest.main()
