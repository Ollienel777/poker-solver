"""The watchdog's timing, on a clock and CPU counters of the test's making."""

import tempfile
import unittest
from pathlib import Path

import _paths
import watchdog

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

    def poweroff(self):
        self.poweroffs.append(self.now)


class WatchdogTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.stop = Path(folder.name) / "run" / "stop"
        self.flag = Path(folder.name) / "run" / "capped"

    def watchdog(self, clock, cap_minutes=600.0, idle_minutes=15.0):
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


if __name__ == "__main__":
    unittest.main()
