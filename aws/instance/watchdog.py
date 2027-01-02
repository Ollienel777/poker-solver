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
- **Record.** Just before that shutdown it leaves the run's record in S3, since the runner,
  hung or dead, will not: a `status.json` whose outcome is `idle`, with the reason, the time and
  the newest checkpoint's iterations, and the solve and boot logs. It never writes over a status
  this instance's runner wrote, whose copy is `work/status.json`, and replaces one an earlier
  instance of the run left in S3. The uploads run at once, side by side, and whatever has not
  finished in `RECORD_SECONDS` (20) is killed: the shutdown matters more than the record, so a
  failed or hanging upload delays it by 20 seconds at most.
- **Faults.** A sample that fails is logged and the next one tried, and each step of the
  shutdown goes ahead whatever the one before it did, so that no fault leaves only the cap.
- **Ready.** Once its options are read it writes `--ready`, and the user data starts the runner
  only then, so a watchdog that cannot start ends the instance instead of leaving it unwatched.
- **Cap.** `--stop-minutes` (10) before `--cap-minutes` since boot, it writes the cap flag and
  the stop file, so that the solver checkpoints and ends and the runner syncs and shuts down.
  At the cap itself the instance powers off whatever happens, by the `shutdown` the user data
  scheduled at boot.

    python3 watchdog.py --cap-minutes 180 --stop-file /run/pk/stop --flag /run/pk/capped \
        --bucket BUCKET --run RUN

It imports nothing of the runner's, so that no fault there can stop the net under it.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path
from typing import Callable, List, Optional, Sequence, Tuple

from imds import Imds

SAMPLE_SECONDS = 60.0
FORCE_AFTER_SECONDS = 180.0
# The most the record may hold the shutdown up. Each upload is a small file, a second or two
# with the AWS CLI's start, and they run side by side.
RECORD_SECONDS = 20.0

# As runner.py's, whose checkpoint names these are.
_CHECKPOINT = re.compile(r"^checkpoint-(\d{12})\.pkc$")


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


def newest_checkpoint(folder: Path) -> Optional[int]:
    """The iterations of the newest checkpoint in `folder`, or None."""
    if not folder.is_dir():
        return None
    found = [_CHECKPOINT.match(path.name) for path in folder.iterdir()]
    return max((int(match.group(1)) for match in found if match), default=None)


def now_iso() -> str:
    return datetime.now(timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z")


class Recorder:
    """Leaves an idle run's record in S3: its status and its logs, within `seconds`."""

    def __init__(
        self,
        bucket: str,
        run: str,
        instance: str,
        work: Path,
        boot_log: Path,
        aws: Sequence[str] = ("aws",),
        seconds: float = RECORD_SECONDS,
        clock: Callable[[], float] = time.monotonic,
    ):
        self.prefix = f"s3://{bucket}/runs/{run}/"
        self.instance = instance
        self.work = work
        self.boot_log = boot_log
        self.aws = list(aws)
        self.seconds = seconds
        self.clock = clock

    def uploads(self, reason: str) -> List[Tuple[Path, str]]:
        """The files to upload and where to: the status first, unless the runner wrote its
        own, then the logs that are there."""
        uploads = []
        if not (self.work / "status.json").exists():
            status = {
                "outcome": "idle",
                "reason": reason,
                "iterations": newest_checkpoint(self.work / "checkpoints"),
                "instance": self.instance,
                "finished": now_iso(),
            }
            path = self.work / "idle-status.json"
            try:
                path.write_text(json.dumps(status, indent=2) + "\n")
                uploads.append((path, "status.json"))
            except OSError as error:
                log(f"could not write the status: {error}")
        else:
            log("the runner wrote the run's status: leaving it")
        for path, key in ((self.work / "solve.log", f"logs/{self.instance}.log"),
                          (self.boot_log, f"logs/{self.instance}-boot.log")):
            if path.exists():
                uploads.append((path, key))
        return uploads

    def __call__(self, reason: str) -> None:
        deadline = self.clock() + self.seconds
        started = []
        for path, key in self.uploads(reason):
            argv = self.aws + ["s3", "cp", str(path), self.prefix + key, "--only-show-errors"]
            try:
                process = subprocess.Popen(argv, stdin=subprocess.DEVNULL,
                                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            except OSError as error:
                log(f"could not upload {key}: {error}")
                continue
            started.append((key, process))
        for key, process in started:
            try:
                code = process.wait(timeout=max(0.0, deadline - self.clock()))
            except subprocess.TimeoutExpired:
                process.kill()
                try:
                    process.wait(timeout=1)
                except subprocess.TimeoutExpired:
                    pass
                log(f"gave up on uploading {key} after {self.seconds:g} s")
                continue
            log(f"uploaded {key}" if code == 0 else f"could not upload {key}: exit {code}")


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
        record: Optional[Callable[[str], None]] = None,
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
        self.record = record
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
            try:
                self.flag.parent.mkdir(parents=True, exist_ok=True)
                self.flag.write_text(f"{now:.0f} s since boot\n")
                self.stop_file.parent.mkdir(parents=True, exist_ok=True)
                self.stop_file.write_text("the run's cap\n")
            except OSError as error:
                log(f"could not write the stop file, so the cap's shutdown will end the run: "
                    f"{error}")
        busy, total = self.read_cpu()
        if self.meter.sample(now, busy, total):
            minutes = self.meter.idle_seconds / 60
            reason = f"idle for {minutes:g} minutes"
            log(f"{reason}, under {self.meter.idle_cores:g} cores busy: shutting down")
            self.shut_down(reason)
            return True
        return False

    def shut_down(self, reason: str) -> None:
        """The record, the shutdown and, if the instance is still up, the forced power-off;
        each goes ahead whatever the one before it did."""
        for what, act in (("leave the record in S3", lambda: self.record and self.record(reason)),
                          ("shut down", lambda: self.shutdown(reason))):
            try:
                act()
            except Exception as error:  # noqa: BLE001 - nothing may stop what follows
                log(f"could not {what}: {type(error).__name__}: {error}")
        self.sleep(self.force_after_seconds)
        log("still up after the shutdown: powering off at once")
        self.force_poweroff()

    def run(self) -> None:
        """Samples until it has shut the instance down. A sample that fails is logged and the
        next one tried, so that no fault ends the watchdog and leaves only the cap."""
        while True:
            try:
                if self.step():
                    return
            except Exception as error:  # noqa: BLE001 - the watchdog must outlive any fault
                log(f"a sample failed, and the next will be tried: "
                    f"{type(error).__name__}: {error}")
            self.sleep(self.sample_seconds)


def parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--cap-minutes", type=float, required=True)
    parser.add_argument("--stop-minutes", type=float, default=10.0)
    parser.add_argument("--idle-minutes", type=float, default=15.0)
    parser.add_argument("--idle-cores", type=float, default=0.5)
    parser.add_argument("--stop-file", type=Path, required=True)
    parser.add_argument("--flag", type=Path, required=True)
    parser.add_argument("--bucket", help="the run's bucket, for the record of an idle shutdown")
    parser.add_argument("--run", help="the run's name, for the record")
    parser.add_argument("--work", type=Path, default=Path("/opt/pk"))
    parser.add_argument("--boot-log", type=Path, default=Path("/var/log/cloud-init-output.log"))
    parser.add_argument("--ready", type=Path,
                        help="a file to write once the options are read, which the user data "
                             "waits for before it starts the runner")
    return parser


def main(argv: Optional[list] = None) -> int:
    args = parser().parse_args(argv)
    cpus = os.cpu_count() or 1
    record = None
    if args.bucket and args.run:
        record = Recorder(args.bucket, args.run, Imds().instance_id() or "unknown", args.work,
                          args.boot_log)
    log(
        f"idle after {args.idle_minutes:g} minutes under {args.idle_cores:g} of {cpus} cores; "
        f"the solve stops {args.stop_minutes:g} minutes before the cap of "
        f"{args.cap_minutes:g} minutes since boot"
    )
    dog = Watchdog(
        cap_seconds=60 * args.cap_minutes,
        stop_seconds=60 * args.stop_minutes,
        idle_cores=args.idle_cores,
        idle_seconds=60 * args.idle_minutes,
        stop_file=args.stop_file,
        flag=args.flag,
        cpus=cpus,
        record=record,
    )
    if args.ready:
        args.ready.parent.mkdir(parents=True, exist_ok=True)
        args.ready.write_text(f"{os.getpid()}\n")
    dog.run()
    return 0


if __name__ == "__main__":
    sys.exit(main())
