"""The watchdog: ends an instance that sits idle, and stops the solve before the run's cap.

It runs beside the runner, and does not depend on it.

- **Idle.** Every minute it reads the CPU counters in `/proc/stat`. When the instance has used
  less than `--idle-cores` cores' worth of CPU (0.5) in every minute for `--idle-minutes` in a
  row (15), it shuts the instance down, and the shutdown terminates it. A solve keeps every core
  busy; its slowest single-threaded steps, a checkpoint at about 45 s and an epoch's discount at
  about 13 s on #68's laptop, keep one core busy, and are far shorter than the window. So the
  watchdog fires when nothing is left running: a solve that crashed, a runner that hung, a
  shutdown that did not happen. If the instance is still up 3 minutes after the shutdown, it
  powers off at once, without stopping the services.
- **Cap.** `--stop-minutes` (10) before `--cap-minutes` since boot, it writes the cap flag and
  the stop file, so that the solver checkpoints and ends and the runner syncs and shuts down.
  At the cap itself the instance powers off whatever happens, by the `shutdown` the user data
  scheduled at boot.

    python3 watchdog.py --cap-minutes 180 --stop-file /run/pk/stop --flag /run/pk/capped
"""

from __future__ import annotations

import argparse
import os
import subprocess
import sys
import time
from pathlib import Path
from typing import Callable, Optional, Tuple

SAMPLE_SECONDS = 60.0
FORCE_AFTER_SECONDS = 180.0


def log(message: str) -> None:
    print(f"pk-watchdog: {message}", flush=True)


def read_cpu(stat: Path = Path("/proc/stat")) -> Tuple[int, int]:
    """The busy and the total jiffies of every CPU since boot, from `/proc/stat`'s `cpu` line.

    The fields are user, nice, system, idle, iowait, irq, softirq and steal; guest time is
    counted in user already. Idle is idle plus iowait.
    """
    for line in stat.read_text().splitlines():
        fields = line.split()
        if fields and fields[0] == "cpu":
            ticks = [int(x) for x in fields[1:9]]
            idle = ticks[3] + ticks[4]
            total = sum(ticks)
            return total - idle, total
    raise ValueError(f"no cpu line in {stat}")


def uptime_seconds(path: Path = Path("/proc/uptime")) -> float:
    return float(path.read_text().split()[0])


class IdleMeter:
    """Counts how long the CPUs have been idle, a sample at a time."""

    def __init__(self, cpus: int, idle_cores: float, idle_seconds: float):
        self.cpus = cpus
        self.idle_cores = idle_cores
        self.idle_seconds = idle_seconds
        self.last: Optional[Tuple[float, int, int]] = None
        self.idle_since: Optional[float] = None

    def sample(self, now: float, busy: int, total: int) -> bool:
        """Takes the counters at `now`; True once every interval since `idle_seconds` ago,
        back to the first sample of the idle stretch, used fewer than `idle_cores` cores."""
        if self.last is not None:
            then, last_busy, last_total = self.last
            ticks = total - last_total
            cores = self.cpus * (busy - last_busy) / ticks if ticks > 0 else 0.0
            if cores < self.idle_cores:
                if self.idle_since is None:
                    self.idle_since = then
            else:
                self.idle_since = None
        self.last = (now, busy, total)
        return self.idle_since is not None and now - self.idle_since >= self.idle_seconds


def shutdown(reason: str) -> None:
    subprocess.run(["shutdown", "-h", "now", f"pk-watchdog: {reason}"], check=False)


def force_poweroff() -> None:
    subprocess.run(["systemctl", "poweroff", "--force", "--force"], check=False)


class Watchdog:
    def __init__(
        self,
        cap_seconds: float,
        stop_seconds: float,
        idle_cores: float,
        idle_seconds: float,
        stop_file: Path,
        flag: Path,
        cpus: int,
        read_cpu: Callable[[], Tuple[int, int]] = read_cpu,
        uptime: Callable[[], float] = uptime_seconds,
        sleep: Callable[[float], None] = time.sleep,
        shutdown: Callable[[str], None] = shutdown,
        force_poweroff: Callable[[], None] = force_poweroff,
        sample_seconds: float = SAMPLE_SECONDS,
        force_after_seconds: float = FORCE_AFTER_SECONDS,
    ):
        self.stop_at = cap_seconds - stop_seconds
        self.stop_file = stop_file
        self.flag = flag
        self.meter = IdleMeter(cpus, idle_cores, idle_seconds)
        self.read_cpu = read_cpu
        self.uptime = uptime
        self.sleep = sleep
        self.shutdown = shutdown
        self.force_poweroff = force_poweroff
        self.sample_seconds = sample_seconds
        self.force_after_seconds = force_after_seconds
        self.stopped = False

    def step(self) -> bool:
        """One sample: stops the solve if the cap is near, and shuts down if idle.
        True once it has shut the instance down."""
        now = self.uptime()
        if not self.stopped and now >= self.stop_at:
            self.stopped = True
            log(f"{now / 60:.1f} minutes since boot: stopping the solve before the cap")
            self.flag.parent.mkdir(parents=True, exist_ok=True)
            self.flag.write_text(f"{now:.0f} s since boot\n")
            self.stop_file.parent.mkdir(parents=True, exist_ok=True)
            self.stop_file.write_text("the run's cap\n")
        busy, total = self.read_cpu()
        if self.meter.sample(now, busy, total):
            minutes = self.meter.idle_seconds / 60
            reason = f"idle for {minutes:g} minutes"
            log(f"{reason}, under {self.meter.idle_cores:g} cores busy: shutting down")
            self.shutdown(reason)
            self.sleep(self.force_after_seconds)
            log("still up after the shutdown: powering off at once")
            self.force_poweroff()
            return True
        return False

    def run(self) -> None:
        while not self.step():
            self.sleep(self.sample_seconds)


def main(argv: Optional[list] = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--cap-minutes", type=float, required=True)
    parser.add_argument("--stop-minutes", type=float, default=10.0)
    parser.add_argument("--idle-minutes", type=float, default=15.0)
    parser.add_argument("--idle-cores", type=float, default=0.5)
    parser.add_argument("--stop-file", type=Path, required=True)
    parser.add_argument("--flag", type=Path, required=True)
    args = parser.parse_args(argv)
    cpus = os.cpu_count() or 1
    log(
        f"idle after {args.idle_minutes:g} minutes under {args.idle_cores:g} of {cpus} cores; "
        f"the solve stops {args.stop_minutes:g} minutes before the cap of "
        f"{args.cap_minutes:g} minutes since boot"
    )
    Watchdog(
        cap_seconds=60 * args.cap_minutes,
        stop_seconds=60 * args.stop_minutes,
        idle_cores=args.idle_cores,
        idle_seconds=60 * args.idle_minutes,
        stop_file=args.stop_file,
        flag=args.flag,
        cpus=cpus,
    ).run()
    return 0


if __name__ == "__main__":
    sys.exit(main())
