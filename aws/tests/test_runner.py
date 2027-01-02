"""The runner, on a folder standing in for S3 and a script standing in for the solver."""

import json
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

import _paths
import runner as runner_module
from runner import AwsError, Paths, Runner, S3, execute

BUCKET = "pk-solver-test"
RUN = "a-test"
FAKE_SOLVER = _paths.TESTS / "fake_solver.py"


class LocalS3:
    """S3 as a folder: `s3://BUCKET/KEY` is `root/BUCKET/KEY`. Syncs upload and delete nothing,
    as the runner's do."""

    def __init__(self, root: Path):
        self.root = root
        self.calls = []

    def path(self, url: str) -> Path:
        assert url.startswith("s3://"), url
        return self.root / url[len("s3://"):]

    def read(self, url):
        self.calls.append(("read", url, time.monotonic()))
        path = self.path(url)
        return path.read_text() if path.is_file() else None

    def write(self, url, text):
        self.calls.append(("write", url, time.monotonic()))
        path = self.path(url)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def list(self, url):
        self.calls.append(("list", url, time.monotonic()))
        path = self.path(url)
        return sorted(p.name for p in path.iterdir() if p.is_file()) if path.is_dir() else []

    def get(self, url, path):
        self.calls.append(("get", url, time.monotonic()))
        path.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(self.path(url), path)

    def put(self, path, url):
        self.calls.append(("put", url, time.monotonic()))
        target = self.path(url)
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(path, target)

    def sync_up(self, folder, url):
        self.calls.append(("sync_up", url, time.monotonic()))
        target = self.path(url)
        target.mkdir(parents=True, exist_ok=True)
        for file in folder.iterdir():
            if file.is_file() and not file.name.startswith(".") and not file.name.endswith(".tmp"):
                try:
                    shutil.copyfile(file, target / file.name)
                except FileNotFoundError:
                    pass  # pruned while the sync ran, as the CLI would skip it

    def sync_down(self, url, folder):
        self.calls.append(("sync_down", url, time.monotonic()))
        shutil.copytree(self.path(url), folder, dirs_exist_ok=True)

    def names(self, key):
        path = self.root / BUCKET / key
        return sorted(p.name for p in path.iterdir()) if path.is_dir() else []

    def json(self, key):
        path = self.root / BUCKET / key
        return json.loads(path.read_text()) if path.is_file() else None


def python_popen(argv, **kwargs):
    """Runs the fake solver, a Python script, as the runner runs the solver."""
    return subprocess.Popen([sys.executable, *argv], **kwargs)


class RunnerTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.dir = Path(folder.name)
        self.s3 = LocalS3(self.dir / "s3")
        work = self.dir / "work"
        (work / "src").mkdir(parents=True)
        flags = self.dir / "flags"
        flags.mkdir()
        self.paths = Paths(work, flags / "stop", flags / "interrupted", flags / "capped",
                           self.dir / "boot.log")
        self.paths.boot_log.write_text("cloud-init output\n")
        self.shutdowns = []

    def settings(self, **fields):
        settings = {
            "run": RUN,
            "config": "a",
            "iterations": 20000,
            "solver_args": ["--step", "1000", "--checkpoint-every", "5000"],
            "buckets": None,
        }
        settings.update(fields)
        self.s3.write(f"s3://{BUCKET}/runs/{RUN}/run.json", json.dumps(settings))
        return settings

    def runner(self, **kwargs):
        options = dict(
            s3=self.s3, bucket=BUCKET, run=RUN, paths=self.paths, instance="i-test",
            solver=FAKE_SOLVER, popen=python_popen, sync_seconds=0.05,
            notice_sync_seconds=0.02, poll_seconds=0.01, sleep=lambda seconds: None,
        )
        options.update(kwargs)
        return Runner(**options)

    def execute(self, runner):
        return execute(runner, shutdown=self.shutdowns.append)

    def put_checkpoints(self, *iterations):
        for i in iterations:
            for name in (runner_module.checkpoint_name(i), runner_module.strategy_name(i)):
                self.s3.write(f"s3://{BUCKET}/runs/{RUN}/checkpoints/{name}", f"{i}\n")

    def solver_argv(self):
        line = next(l for l in self.paths.log.read_text().splitlines() if l.startswith("argv "))
        return line.split()[1:]

    def test_a_fresh_run_solves_syncs_every_checkpoint_and_shuts_down_when_done(self):
        self.settings(buckets="buckets/0123456789abcdef")
        for name in ("flop.pkb", "turn.pkb", "river.pkb"):
            self.s3.write(f"s3://{BUCKET}/buckets/0123456789abcdef/{name}", name)
        status = self.execute(self.runner())
        self.assertEqual(status["outcome"], "done")
        self.assertEqual(status["iterations"], 20000)
        self.assertEqual(self.shutdowns, ["done"], "the run shuts down once, when done")
        self.assertEqual(self.s3.json(f"runs/{RUN}/status.json")["outcome"], "done")
        # Every checkpoint reached S3, although the solve kept only the last two.
        names = self.s3.names(f"runs/{RUN}/checkpoints")
        for i in (5000, 10000, 15000, 20000):
            self.assertIn(runner_module.checkpoint_name(i), names)
        self.assertEqual(len(list(self.paths.checkpoints.glob("checkpoint-*.pkc"))), 2)
        self.assertFalse([n for n in names if n.startswith(".")], "no temporary file")
        self.assertIn("i-test.log", self.s3.names(f"runs/{RUN}/logs"))
        self.assertIn("i-test-boot.log", self.s3.names(f"runs/{RUN}/logs"))
        argv = self.solver_argv()
        self.assertNotIn("--resume", argv)
        self.assertEqual(argv[argv.index("--buckets") + 1], str(self.paths.buckets))
        self.assertTrue((self.paths.buckets / "river.pkb").exists())

    def test_a_run_resumes_from_the_newest_two_checkpoints_in_s3(self):
        self.settings()
        self.put_checkpoints(5000, 10000, 15000)
        status = self.execute(self.runner())
        self.assertEqual(status["outcome"], "done")
        gets = [url.rsplit("/", 1)[1] for kind, url, _ in self.s3.calls if kind == "get"]
        self.assertEqual(sorted(gets), sorted([
            runner_module.checkpoint_name(10000), runner_module.strategy_name(10000),
            runner_module.checkpoint_name(15000), runner_module.strategy_name(15000),
        ]))
        self.assertIn("--resume", self.solver_argv())
        self.assertIn("Resumed at 15000", self.paths.log.read_text())

    def test_a_run_that_is_done_is_not_solved_again(self):
        self.settings()
        self.s3.write(f"s3://{BUCKET}/runs/{RUN}/status.json", json.dumps({"outcome": "done"}))
        status = self.execute(self.runner(popen=None))
        self.assertIsNone(status)
        self.assertEqual(self.shutdowns, ["nothing left to solve"])
        self.assertEqual(self.s3.json(f"runs/{RUN}/status.json"), {"outcome": "done"})
        # Kept where the watchdog looks, so that it does not write `idle` over it.
        self.assertEqual(json.loads(self.paths.status.read_text()), {"outcome": "done"})

    def test_the_status_written_is_kept_for_the_watchdog(self):
        self.settings()
        status = self.execute(self.runner())
        self.assertEqual(json.loads(self.paths.status.read_text()), status)
        self.assertEqual(self.s3.json(f"runs/{RUN}/status.json"), status)

    def test_each_sync_uploads_both_logs(self):
        # So that a run the cap's shutdown ends, which records nothing, leaves its logs.
        self.paths.log.write_text("the solve so far\n")
        self.assertTrue(self.runner().sync())
        self.assertEqual(sorted(self.s3.names(f"runs/{RUN}/logs")),
                         ["i-test-boot.log", "i-test.log"])

    def interrupt_after(self, seconds, flag):
        """Writes `flag` and the stop file `seconds` after the solver has started."""
        def act():
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline and not (
                    self.paths.log.exists() and "argv " in self.paths.log.read_text()):
                time.sleep(0.01)
            time.sleep(seconds)
            flag.write_text("notice\n")
            self.paths.stop_file.write_text("stop\n")
        thread = threading.Thread(target=act)
        thread.start()
        return thread

    def test_the_spot_notice_checkpoints_syncs_fast_and_shuts_down(self):
        self.settings(iterations=10**9, solver_args=[
            "--step", "100", "--checkpoint-every", "10000000", "--stop-seconds", "0.5"])
        thread = self.interrupt_after(0.3, self.paths.interrupted)
        status = self.execute(self.runner(sync_seconds=30))
        thread.join()
        self.assertEqual(status["outcome"], "interrupted")
        self.assertEqual(self.shutdowns, ["interrupted"])
        stopped = status["iterations"]
        self.assertTrue(0 < stopped < 10**9)
        self.assertIn(runner_module.checkpoint_name(stopped),
                      self.s3.names(f"runs/{RUN}/checkpoints"))
        self.assertFalse(self.paths.stop_file.exists(), "the solver answered the stop file")
        # At the cadence of 30 s nothing would have synced before the solver ended; after the
        # notice the runner synced every 0.02 s while the checkpoint was written.
        syncs = [t for kind, url, t in self.s3.calls if kind == "sync_up"]
        self.assertGreaterEqual(len(syncs), 5)

    def test_the_cap_checkpoints_and_shuts_down(self):
        self.settings(iterations=10**9, solver_args=["--step", "100"])
        thread = self.interrupt_after(0.3, self.paths.capped)
        status = self.execute(self.runner())
        thread.join()
        self.assertEqual(status["outcome"], "capped")
        self.assertEqual(self.shutdowns, ["capped"])
        self.assertEqual(self.s3.json(f"runs/{RUN}/status.json")["outcome"], "capped")

    def test_a_solve_that_fails_is_recorded_with_its_log_and_shuts_down(self):
        self.settings(solver_args=["--step", "1000", "--exit-code", "3"])
        status = self.execute(self.runner())
        self.assertEqual(status["outcome"], "failed")
        self.assertEqual(status["exit_code"], 3)
        self.assertIn("solver: failed", status["log_tail"])
        self.assertEqual(self.shutdowns, ["failed"])
        self.assertIn(runner_module.checkpoint_name(5000),
                      self.s3.names(f"runs/{RUN}/checkpoints"))

    def test_an_error_before_the_solve_is_recorded_and_shuts_down(self):
        # No run.json.
        status = self.execute(self.runner())
        self.assertEqual(status["outcome"], "failed")
        self.assertIn("run.json", status["error"])
        self.assertEqual(self.shutdowns, ["failed"])
        self.assertEqual(self.s3.json(f"runs/{RUN}/status.json")["outcome"], "failed")

    def test_a_run_whose_last_sync_fails_is_not_done_and_still_shuts_down(self):
        self.settings()
        broken = self.runner()

        def refuse(*args):
            raise AwsError("access denied")

        self.s3.write = refuse
        self.s3.put = refuse
        self.s3.sync_up = refuse
        status = self.execute(broken)
        self.assertEqual(status["outcome"], "failed")
        self.assertEqual(status["error"], "the last sync to S3 failed")
        self.assertEqual(status["iterations"], 20000, "solved, but not in S3")
        self.assertEqual(self.shutdowns, ["failed"])

    def test_a_stop_asked_for_before_the_solve_starts_skips_it(self):
        self.settings()
        self.paths.interrupted.write_text("notice\n")
        self.paths.stop_file.write_text("stop\n")
        status = self.execute(self.runner(popen=None))
        self.assertEqual(status["outcome"], "interrupted")
        self.assertEqual(self.shutdowns, ["interrupted"])

    def test_an_idle_test_waits_without_solving_until_the_watchdog(self):
        self.settings(idle_test=True)
        waits = []

        def sleep(seconds):
            waits.append(seconds)
            if len(waits) == 3:
                self.paths.capped.write_text("cap\n")
                self.paths.stop_file.write_text("stop\n")

        status = self.execute(self.runner(popen=None, sleep=sleep))
        self.assertEqual(waits, [30, 30, 30])
        self.assertEqual(status["outcome"], "capped")
        self.assertFalse(self.paths.log.exists(), "no solve")

    def test_the_solver_is_built_with_the_toolchain_of_the_repository(self):
        commands = []
        runner = self.runner(solver=None, home=self.dir / "home",
                             command=lambda argv, cwd=None: commands.append((argv, cwd)))
        with mock.patch.object(runner_module.shutil, "which", return_value=None):
            solver = runner.build()
        self.assertEqual(solver, self.paths.src / "target" / "release" / "solver")
        cargo = str(self.dir / "home" / ".cargo" / "bin" / "cargo")
        rustup = str(self.dir / "home" / ".cargo" / "bin" / "rustup")
        self.assertEqual([argv[0] for argv, _ in commands],
                         ["dnf", "curl", "sh", rustup, cargo])
        self.assertIn("https://sh.rustup.rs", commands[1][0])
        self.assertEqual(commands[3], ([rustup, "toolchain", "install"], self.paths.src))
        self.assertEqual(commands[4], (
            [cargo, "build", "--release", "--locked", "-p", "pk-cli"], self.paths.src))

    def test_the_runs_options_may_not_set_what_the_runner_sets(self):
        runner = self.runner()
        for option in ("--resume", "--checkpoint-dir=x", "--stop-file", "--no-checkpoints"):
            with self.assertRaises(ValueError):
                runner.solver_argv(Path("solver"), {"config": "a", "iterations": 1,
                                                    "solver_args": [option]}, resume=False)


class Completed:
    def __init__(self, returncode=0, stdout="", stderr=""):
        self.returncode = returncode
        self.stdout = stdout
        self.stderr = stderr


class S3CommandsTest(unittest.TestCase):
    def s3(self, *answers):
        calls = []
        answers = list(answers)

        def run(argv, **kwargs):
            calls.append((argv, kwargs))
            return answers.pop(0) if answers else Completed()

        return S3(run), calls

    def test_the_sync_up_skips_temporary_files_and_deletes_nothing(self):
        s3, calls = self.s3()
        s3.sync_up(Path("ck"), "s3://b/runs/r/checkpoints/")
        argv = calls[0][0]
        self.assertEqual(argv[:5], ["aws", "s3", "sync", "ck", "s3://b/runs/r/checkpoints/"])
        self.assertIn(".*", argv)
        self.assertIn("*.tmp", argv)
        self.assertNotIn("--delete", argv)

    def test_reading_a_missing_object_is_none_and_a_refusal_raises(self):
        missing = Completed(1, stderr="fatal error: An error occurred (404) when calling the "
                                      "HeadObject operation: Key \"x\" does not exist")
        refused = Completed(1, stderr="fatal error: An error occurred (403) Forbidden")
        s3, _ = self.s3(missing, refused)
        self.assertIsNone(s3.read("s3://b/x"))
        with self.assertRaises(AwsError):
            s3.read("s3://b/x")

    def test_a_listing_gives_the_names_and_an_empty_prefix_none(self):
        listing = Completed(0, stdout=(
            "                           PRE logs/\n"
            "2026-12-28 10:00:00   48400000 checkpoint-000002500000.pkc\n"
            "2026-12-28 10:00:01    4100000 strategy-000002500000.json.zst\n"))
        s3, _ = self.s3(listing, Completed(1))
        self.assertEqual(s3.list("s3://b/p/"),
                         ["checkpoint-000002500000.pkc", "strategy-000002500000.json.zst"])
        self.assertEqual(s3.list("s3://b/q/"), [])


if __name__ == "__main__":
    unittest.main()
