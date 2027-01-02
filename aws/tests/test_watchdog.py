"""The watchdog's timing, on a clock and CPU counters of the test's making, and the record it
leaves in S3 before an idle shutdown, through a stand-in AWS CLI."""

import json
import sys
import tempfile
import time
import unittest
from pathlib import Path

import _paths
import watchdog

FAKE_AWS = _paths.TESTS / "fake_aws.py"

PROC_STAT = """cpu  4705 150 1120 16250 520 0 30 0 0 0
cpu0 2352 75 560 8125 260 0 15 0 0 0
intr 114930548 113199788 3 0 5 263 0 4 [...]
"""


class Clock:
    """Minutes since boot that move only when the watchdog sleeps, and a load to report."""

    def __init__(self, cpus):
        self.now = 0.0
        self.cpus = cpus
        self.busy = 0
        self.total = 0
        self.cores = float(cpus)
        self.shutdowns = []
        self.poweroffs = []
        self.events = []

    def sleep(self, seconds):
        # Each second of every CPU is 100 ticks, `cores` of them busy.
        ticks = round(seconds * 100)
        self.busy += round(ticks * self.cores)
        self.total += ticks * self.cpus
        self.now += seconds

    def read_cpu(self):
        return self.busy, self.total

    def shutdown(self, reason):
        self.shutdowns.append((self.now, reason))
        self.events.append("shutdown")

    def poweroff(self):
        self.poweroffs.append(self.now)
        self.events.append("poweroff")


class WatchdogTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.stop = Path(folder.name) / "run" / "stop"
        self.flag = Path(folder.name) / "run" / "capped"

    def watchdog(self, clock, cap_minutes=600.0, idle_minutes=15.0, record=None):
        return watchdog.Watchdog(
            cap_seconds=60 * cap_minutes,
            stop_seconds=600,
            idle_cores=0.5,
            idle_seconds=60 * idle_minutes,
            stop_file=self.stop,
            flag=self.flag,
            cpus=clock.cpus,
            read_cpu=clock.read_cpu,
            uptime=lambda: clock.now,
            sleep=clock.sleep,
            shutdown=clock.shutdown,
            force_poweroff=clock.poweroff,
            record=record,
        )

    def run_minutes(self, dog, clock, minutes, cores):
        """Steps the watchdog once a minute for `minutes`, the instance using `cores`."""
        clock.cores = cores
        for _ in range(minutes):
            if dog.step():
                return True
            clock.sleep(60)
        return False

    def test_reads_the_cpu_counters_of_proc_stat(self):
        with tempfile.TemporaryDirectory() as folder:
            stat = Path(folder) / "stat"
            stat.write_text(PROC_STAT)
            busy, total = watchdog.read_cpu(stat)
        # user + nice + system + irq + softirq + steal busy; idle and iowait not.
        self.assertEqual(busy, 4705 + 150 + 1120 + 0 + 30 + 0)
        self.assertEqual(total, busy + 16250 + 520)

    def test_shuts_down_after_fifteen_idle_minutes_and_powers_off_if_still_up(self):
        clock = Clock(cpus=32)
        dog = self.watchdog(clock)
        # A solve on every core for an hour, then nothing.
        self.assertFalse(self.run_minutes(dog, clock, 60, cores=32.0))
        self.assertEqual(clock.shutdowns, [])
        idle_from = clock.now
        self.assertTrue(self.run_minutes(dog, clock, 30, cores=0.02))
        when, reason = clock.shutdowns[0]
        self.assertEqual(when - idle_from, 15 * 60, "fifteen minutes after the load went")
        self.assertEqual(reason, "idle for 15 minutes")
        self.assertEqual(clock.poweroffs, [when + 180])
        self.assertEqual(len(clock.shutdowns), 1)

    def test_one_busy_minute_starts_the_count_again(self):
        clock = Clock(cpus=64)
        dog = self.watchdog(clock)
        self.assertFalse(self.run_minutes(dog, clock, 14, cores=0.1))
        # A checkpoint's minute on one core of 64 is not idle.
        self.assertFalse(self.run_minutes(dog, clock, 1, cores=1.0))
        self.assertFalse(self.run_minutes(dog, clock, 14, cores=0.1))
        self.assertEqual(clock.shutdowns, [])
        self.assertTrue(self.run_minutes(dog, clock, 2, cores=0.1))
        self.assertEqual(clock.shutdowns[0][0], (14 + 1 + 15) * 60)

    def test_a_single_threaded_checkpoint_or_discount_is_not_idle(self):
        clock = Clock(cpus=64)
        dog = self.watchdog(clock)
        # A solve's slow single-threaded steps keep one core busy, as a long one would.
        self.assertFalse(self.run_minutes(dog, clock, 120, cores=1.0))
        self.assertEqual(clock.shutdowns, [])

    def test_stops_the_solve_ten_minutes_before_the_cap_once(self):
        clock = Clock(cpus=8)
        dog = self.watchdog(clock, cap_minutes=60)
        self.assertFalse(self.run_minutes(dog, clock, 50, cores=8.0))
        self.assertFalse(self.stop.exists())
        self.assertFalse(self.run_minutes(dog, clock, 1, cores=8.0))
        self.assertTrue(self.stop.exists(), "the stop file at 50 minutes")
        self.assertTrue(self.flag.exists())
        # The solver answers by removing the file; the watchdog does not write it again.
        self.stop.unlink()
        self.assertFalse(self.run_minutes(dog, clock, 5, cores=8.0))
        self.assertFalse(self.stop.exists())
        self.assertEqual(clock.shutdowns, [], "the stop does not shut down by itself")

    def test_the_idle_window_holds_while_the_instance_boots(self):
        # The boot's downloads and build: under a core for a few minutes at a time.
        clock = Clock(cpus=4)
        dog = self.watchdog(clock)
        for _ in range(3):
            self.assertFalse(self.run_minutes(dog, clock, 4, cores=0.2))
            self.assertFalse(self.run_minutes(dog, clock, 3, cores=4.0))
        self.assertEqual(clock.shutdowns, [])

    def idle_shutdown(self, record):
        """Runs a watchdog with `record` to an idle shutdown: the clock, and the wall time the
        step that shut down took."""
        clock = Clock(cpus=4)
        dog = self.watchdog(clock, idle_minutes=5, record=record)
        clock.cores = 0.0
        while True:
            started = time.monotonic()
            if dog.step():
                return clock, time.monotonic() - started
            clock.sleep(60)

    def test_the_record_goes_up_before_the_shutdown(self):
        records = []

        def record(reason):
            records.append(reason)
            clock.events.append("record")

        clock = Clock(cpus=4)
        dog = self.watchdog(clock, idle_minutes=5, record=record)
        self.assertTrue(self.run_minutes(dog, clock, 10, cores=0.0))
        self.assertEqual(records, ["idle for 5 minutes"])
        self.assertEqual(clock.events, ["record", "shutdown", "poweroff"])

    def test_a_record_that_raises_still_shuts_down_and_powers_off_on_time(self):
        def record(reason):
            raise RuntimeError("no network")

        clock, _ = self.idle_shutdown(record)
        self.assertEqual(clock.shutdowns, [(300.0, "idle for 5 minutes")])
        self.assertEqual(clock.poweroffs, [480.0])

    def test_a_shutdown_that_raises_still_powers_off(self):
        clock = Clock(cpus=4)

        def shutdown(reason):
            clock.events.append("shutdown")
            raise FileNotFoundError("shutdown")

        dog = watchdog.Watchdog(
            cap_seconds=36000, stop_seconds=600, idle_cores=0.5, idle_seconds=300,
            stop_file=self.stop, flag=self.flag, cpus=4, read_cpu=clock.read_cpu,
            uptime=lambda: clock.now, sleep=clock.sleep, shutdown=shutdown,
            force_poweroff=clock.poweroff,
        )
        clock.cores = 0.0
        dog.run()
        self.assertEqual(clock.events, ["shutdown", "poweroff"])
        self.assertEqual(clock.poweroffs, [480.0])

    def test_a_sample_that_fails_does_not_end_the_watchdog(self):
        clock = Clock(cpus=4)
        reads = []

        def read_cpu():
            reads.append(clock.now)
            if len(reads) <= 3:
                raise OSError("/proc/stat")
            return clock.read_cpu()

        dog = watchdog.Watchdog(
            cap_seconds=36000, stop_seconds=600, idle_cores=0.5, idle_seconds=300,
            stop_file=self.stop, flag=self.flag, cpus=4, read_cpu=read_cpu,
            uptime=lambda: clock.now, sleep=clock.sleep, shutdown=clock.shutdown,
            force_poweroff=clock.poweroff,
        )
        clock.cores = 0.0
        dog.run()
        # Three failed samples, then five idle minutes from the first that worked.
        self.assertEqual(clock.shutdowns, [((3 + 5) * 60.0, "idle for 5 minutes")])
        self.assertEqual(clock.poweroffs, [(3 + 5) * 60.0 + 180])

    def test_a_stop_file_that_cannot_be_written_still_lets_the_idle_shutdown_come(self):
        clock = Clock(cpus=4)
        blocked = Path(self.stop).parent.parent / "a-file"
        blocked.write_text("not a folder")
        dog = watchdog.Watchdog(
            cap_seconds=60 * 12, stop_seconds=600, idle_cores=0.5, idle_seconds=300,
            stop_file=blocked / "stop", flag=blocked / "capped", cpus=4,
            read_cpu=clock.read_cpu, uptime=lambda: clock.now, sleep=clock.sleep,
            shutdown=clock.shutdown, force_poweroff=clock.poweroff,
        )
        self.assertTrue(self.run_minutes(dog, clock, 10, cores=0.0))
        self.assertEqual(clock.shutdowns, [(300.0, "idle for 5 minutes")])

    def test_a_failing_upload_still_shuts_down_at_once(self):
        with tempfile.TemporaryDirectory() as folder:
            record = RecordTest.recorder(Path(folder), "fail", seconds=20)
            clock, took = self.idle_shutdown(record)
        self.assertEqual(clock.shutdowns, [(300.0, "idle for 5 minutes")])
        self.assertEqual(clock.poweroffs, [480.0])
        self.assertLess(took, 10, "a refused upload returns as soon as the CLI does")

    def test_a_hanging_upload_still_shuts_down_on_time(self):
        with tempfile.TemporaryDirectory() as folder:
            record = RecordTest.recorder(Path(folder), "hang", seconds=1)
            clock, took = self.idle_shutdown(record)
        self.assertEqual(clock.shutdowns, [(300.0, "idle for 5 minutes")])
        self.assertEqual(clock.poweroffs, [480.0])
        self.assertLess(took, 6, "the uploads are killed at the record's deadline, 1 s here")


class RecordTest(unittest.TestCase):
    """The record an idle shutdown leaves in S3: `ROOT/BUCKET/runs/RUN/` for the stand-in."""

    @staticmethod
    def recorder(folder, mode, seconds=20.0, aws=None):
        work = folder / "work"
        (work / "checkpoints").mkdir(parents=True, exist_ok=True)
        return watchdog.Recorder(
            "pk-bucket", "a-test", "i-test", work, folder / "boot.log",
            aws=aws or [sys.executable, str(FAKE_AWS), str(folder / "s3"), mode],
            seconds=seconds,
        )

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.dir = Path(folder.name)
        self.work = self.dir / "work"
        (self.work / "checkpoints").mkdir(parents=True)
        for name in ("checkpoint-000000100000.pkc", "checkpoint-000000123456.pkc",
                     ".checkpoint-000000150000.pkc.tmp", "strategy-000000123456.json.zst"):
            (self.work / "checkpoints" / name).write_text("x")
        (self.work / "solve.log").write_text("the solve's output\n")
        (self.dir / "boot.log").write_text("cloud-init output\n")
        self.run_dir = self.dir / "s3" / "pk-bucket" / "runs" / "a-test"

    def test_an_idle_shutdown_leaves_its_status_and_both_logs(self):
        self.recorder(self.dir, "ok")("idle for 15 minutes")
        status = json.loads((self.run_dir / "status.json").read_text())
        self.assertEqual(status["outcome"], "idle")
        self.assertEqual(status["reason"], "idle for 15 minutes")
        self.assertEqual(status["iterations"], 123456, "the newest whole checkpoint")
        self.assertEqual(status["instance"], "i-test")
        self.assertRegex(status["finished"], r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$")
        self.assertEqual((self.run_dir / "logs" / "i-test.log").read_text(),
                         "the solve's output\n")
        self.assertEqual((self.run_dir / "logs" / "i-test-boot.log").read_text(),
                         "cloud-init output\n")

    def test_a_run_with_no_checkpoint_says_so(self):
        for path in (self.work / "checkpoints").iterdir():
            path.unlink()
        (self.work / "solve.log").unlink()
        self.recorder(self.dir, "ok")("idle for 15 minutes")
        self.assertIsNone(json.loads((self.run_dir / "status.json").read_text())["iterations"])
        self.assertEqual(sorted(p.name for p in (self.run_dir / "logs").iterdir()),
                         ["i-test-boot.log"], "only the logs that are there")

    def test_a_relaunch_replaces_the_status_the_last_instance_left(self):
        # S3 holds the last instance's `capped` while this one runs; this instance's runner has
        # written nothing, so the status becomes this instance's `idle`.
        (self.run_dir).mkdir(parents=True)
        (self.run_dir / "status.json").write_text(
            json.dumps({"outcome": "capped", "instance": "i-last", "iterations": 100000}))
        self.recorder(self.dir, "ok")("idle for 15 minutes")
        status = json.loads((self.run_dir / "status.json").read_text())
        self.assertEqual((status["outcome"], status["instance"]), ("idle", "i-test"))
        self.assertEqual(status["iterations"], 123456)

    def test_a_final_status_from_the_runner_is_not_overwritten(self):
        (self.work / "status.json").write_text(json.dumps({"outcome": "capped"}))
        self.recorder(self.dir, "ok")("idle for 15 minutes")
        self.assertFalse((self.run_dir / "status.json").exists())
        self.assertTrue((self.run_dir / "logs" / "i-test.log").exists(), "the logs still go")

    def test_a_failing_upload_is_no_error(self):
        started = time.monotonic()
        self.recorder(self.dir, "fail")("idle for 15 minutes")
        self.assertLess(time.monotonic() - started, 10)
        self.assertFalse(self.run_dir.exists())

    def test_a_hanging_upload_is_killed_at_the_deadline(self):
        started = time.monotonic()
        self.recorder(self.dir, "hang", seconds=1)("idle for 15 minutes")
        self.assertLess(time.monotonic() - started, 6)
        self.assertFalse(self.run_dir.exists())

    def test_a_missing_cli_is_no_error(self):
        self.recorder(self.dir, "ok", aws=[str(self.dir / "no-such-aws")])("idle for 15 minutes")
        self.assertFalse(self.run_dir.exists())


if __name__ == "__main__":
    unittest.main()
