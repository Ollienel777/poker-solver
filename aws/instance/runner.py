"""The run on the instance: builds the solver, fetches the run's inputs and newest checkpoints
from S3, solves, syncs the checkpoints to S3 as they are written, records how the run ended,
and shuts the instance down, which terminates it.

The run's folder in S3, `s3://BUCKET/runs/RUN/`, holds what `aws/launch.py` put there and what
the instances write:

    source.tar.gz       the repository at the launched commit, this script included
    run.json            the solve: its config, iterations, other solver options and buckets
    checkpoints/        the checkpoint folder, synced up every minute and never pruned
    logs/INSTANCE.log   each instance's solve output, and INSTANCE-boot.log its boot's, uploaded
                        with every sync and at the end
    status.json         how the last instance's run ended

A run whose status is `done` is not solved again. Otherwise the newest two checkpoints in S3,
and the strategy files beside them, are fetched, and the solve resumes from the newest whole
one (`pk_preflop::checkpoint`), so a run cut short by a spot interruption, the cap or a crash
goes on from its last checkpoint when it is launched again.

The solve ends in one of these, written to `status.json`:

- `done`: the checkpoint at the run's iterations is written and synced.
- `interrupted`: the spot handler saw the two-minute notice and stopped the solve.
- `capped`: the watchdog stopped the solve before the run's cap.
- `stopped`: the solve stopped on its stop file for another reason.
- `failed`: the build, a download, the solve or the last sync failed; the error and the log's
  tail say why.

The runner keeps a copy of the status it wrote in `WORK/status.json`, so that the watchdog,
which writes `idle` when it shuts down an instance where nothing ran for its window, never
writes over it.

    python3 runner.py --bucket BUCKET --run RUN
"""

from __future__ import annotations

import argparse
import json
import re
import shutil
import subprocess
import sys
import time
import traceback
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from typing import Callable, List, Optional

from imds import Imds

# As `pk_preflop::checkpoint::KEEP`: the checkpoints a solve keeps, and a resume fetches.
KEEP = 2
SYNC_SECONDS = 60.0
# After the spot notice, the sync runs this often, so that the checkpoint the solver writes
# reaches S3 within seconds of being written.
NOTICE_SYNC_SECONDS = 5.0
# How often the runner looks for the notice while the solver runs.
POLL_SECONDS = 1.0
LOG_TAIL_LINES = 30

# The options the runner sets itself, which a run's `solver_args` may not hold.
RUNNER_OPTIONS = (
    "--config",
    "--iterations",
    "--buckets",
    "--checkpoint-dir",
    "--stop-file",
    "--resume",
    "--no-checkpoints",
)

_CHECKPOINT = re.compile(r"^checkpoint-(\d{12})\.pkc$")


def log(message: str) -> None:
    print(f"pk-run: {message}", flush=True)


def checkpoint_name(iterations: int) -> str:
    return f"checkpoint-{iterations:012d}.pkc"


def strategy_name(iterations: int) -> str:
    return f"strategy-{iterations:012d}.json.zst"


def checkpoint_iterations(name: str) -> Optional[int]:
    match = _CHECKPOINT.match(name)
    return int(match.group(1)) if match else None


def newest_checkpoint(folder: Path) -> Optional[int]:
    if not folder.is_dir():
        return None
    found = [checkpoint_iterations(path.name) for path in folder.iterdir()]
    found = [iterations for iterations in found if iterations is not None]
    return max(found) if found else None


def now_iso() -> str:
    return datetime.now(timezone.utc).replace(microsecond=0).isoformat().replace("+00:00", "Z")


class AwsError(RuntimeError):
    pass


class S3:
    """S3 through the AWS CLI, signed for by the instance's role."""

    def __init__(self, run: Callable[..., subprocess.CompletedProcess] = subprocess.run):
        self._run = run

    def _aws(self, args: List[str], timeout: float, stdin: Optional[str] = None):
        result = self._run(
            ["aws", *args],
            input=stdin,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
        return result

    def read(self, url: str) -> Optional[str]:
        """The object's text, or None if there is no such object."""
        result = self._aws(["s3", "cp", url, "-", "--only-show-errors"], timeout=120)
        if result.returncode == 0:
            return result.stdout
        if "404" in result.stderr or "Not Found" in result.stderr:
            return None
        raise AwsError(f"could not read {url}: {result.stderr.strip()}")

    def write(self, url: str, text: str) -> None:
        result = self._aws(["s3", "cp", "-", url, "--only-show-errors"], timeout=120, stdin=text)
        if result.returncode != 0:
            raise AwsError(f"could not write {url}: {result.stderr.strip()}")

    def list(self, url: str) -> List[str]:
        """The names of the objects directly under the prefix `url`, which ends in `/`."""
        result = self._aws(["s3", "ls", url], timeout=120)
        if result.returncode != 0:
            # `aws s3 ls` fails with no output when nothing is under the prefix.
            if result.stderr.strip():
                raise AwsError(f"could not list {url}: {result.stderr.strip()}")
            return []
        names = []
        for line in result.stdout.splitlines():
            fields = line.split()
            if len(fields) >= 4 and fields[0] != "PRE":
                names.append(fields[3])
        return names

    def get(self, url: str, path: Path) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        result = self._aws(["s3", "cp", url, str(path), "--only-show-errors"], timeout=3600)
        if result.returncode != 0:
            raise AwsError(f"could not fetch {url}: {result.stderr.strip()}")

    def put(self, path: Path, url: str) -> None:
        result = self._aws(["s3", "cp", str(path), url, "--only-show-errors"], timeout=3600)
        if result.returncode != 0:
            raise AwsError(f"could not upload {path}: {result.stderr.strip()}")

    def sync_up(self, folder: Path, url: str) -> None:
        """Uploads the files of `folder` that S3 lacks or holds older, and deletes nothing.
        Files whose names start with `.`, the solver's temporary files, stay behind."""
        result = self._aws(
            ["s3", "sync", str(folder), url, "--exclude", ".*", "--exclude", "*.tmp",
             "--only-show-errors"],
            timeout=1800,
        )
        if result.returncode != 0:
            raise AwsError(f"could not sync {folder} to {url}: {result.stderr.strip()}")

    def sync_down(self, url: str, folder: Path) -> None:
        folder.mkdir(parents=True, exist_ok=True)
        result = self._aws(["s3", "sync", url, str(folder), "--only-show-errors"], timeout=3600)
        if result.returncode != 0:
            raise AwsError(f"could not fetch {url}: {result.stderr.strip()}")


@dataclass
class Paths:
    work: Path
    stop_file: Path
    interrupted: Path
    capped: Path
    boot_log: Path

    @property
    def src(self) -> Path:
        return self.work / "src"

    @property
    def checkpoints(self) -> Path:
        return self.work / "checkpoints"

    @property
    def buckets(self) -> Path:
        return self.work / "buckets"

    @property
    def log(self) -> Path:
        return self.work / "solve.log"

    @property
    def status(self) -> Path:
        """The copy of the final status the runner wrote, which the watchdog leaves alone."""
        return self.work / "status.json"


def run_command(argv: List[str], cwd: Optional[Path] = None) -> None:
    log("$ " + " ".join(argv))
    subprocess.run(argv, cwd=cwd, check=True)


def shutdown(reason: str) -> None:
    subprocess.run(["shutdown", "-h", "now", f"pk-run: {reason}"], check=False)


class Runner:
    def __init__(
        self,
        s3: S3,
        bucket: str,
        run: str,
        paths: Paths,
        instance: str,
        solver: Optional[Path] = None,
        command: Callable[..., None] = run_command,
        popen: Callable[..., subprocess.Popen] = subprocess.Popen,
        sync_seconds: float = SYNC_SECONDS,
        notice_sync_seconds: float = NOTICE_SYNC_SECONDS,
        poll_seconds: float = POLL_SECONDS,
        home: Optional[Path] = None,
        sleep: Callable[[float], None] = time.sleep,
    ):
        self.s3 = s3
        self.prefix = f"s3://{bucket}/runs/{run}/"
        self.bucket = bucket
        self.paths = paths
        self.instance = instance
        self.solver = solver
        self.command = command
        self.popen = popen
        self.sync_seconds = sync_seconds
        self.notice_sync_seconds = notice_sync_seconds
        self.poll_seconds = poll_seconds
        self.home = home or Path.home()
        self.sleep = sleep
        self.target: Optional[int] = None

    def url(self, key: str) -> str:
        return self.prefix + key

    def stop_requested(self) -> bool:
        paths = self.paths
        return paths.stop_file.exists() or paths.interrupted.exists() or paths.capped.exists()

    def build(self) -> Path:
        """Builds `solver` from the source, with the toolchain of `rust-toolchain.toml`."""
        cargo = self.home / ".cargo" / "bin" / "cargo"
        rustup = self.home / ".cargo" / "bin" / "rustup"
        if shutil.which("cc") is None:
            self.command(["dnf", "install", "-y", "-q", "gcc"])
        if not cargo.exists():
            installer = self.paths.work / "rustup-init.sh"
            self.command(
                ["curl", "--proto", "=https", "--tlsv1.2", "-sSf", "https://sh.rustup.rs",
                 "-o", str(installer)]
            )
            self.command(
                ["sh", str(installer), "-y", "--profile", "minimal", "--default-toolchain", "none"]
            )
        self.command([str(rustup), "toolchain", "install"], cwd=self.paths.src)
        self.command([str(cargo), "build", "--release", "--locked", "-p", "pk-cli"],
                     cwd=self.paths.src)
        return self.paths.src / "target" / "release" / "solver"

    def fetch_checkpoints(self) -> Optional[int]:
        """Fetches the newest checkpoints in S3 and their strategy files; the newest's
        iterations, or None if there is none."""
        names = self.s3.list(self.url("checkpoints/"))
        found = sorted(i for i in map(checkpoint_iterations, names) if i is not None)
        for iterations in found[-KEEP:]:
            for name in (checkpoint_name(iterations), strategy_name(iterations)):
                if name in names:
                    self.s3.get(self.url("checkpoints/" + name), self.paths.checkpoints / name)
        if found:
            log(f"fetched the checkpoints at {', '.join(str(i) for i in found[-KEEP:])}")
        return found[-1] if found else None

    def solver_argv(self, solver: Path, settings: dict, resume: bool) -> List[str]:
        extra = list(settings.get("solver_args", []))
        for option in extra:
            if option.split("=")[0] in RUNNER_OPTIONS:
                raise ValueError(f"run.json's solver_args may not set {option}")
        argv = [
            str(solver), "solve-preflop",
            "--config", str(settings["config"]),
            "--iterations", str(int(settings["iterations"])),
            "--checkpoint-dir", str(self.paths.checkpoints),
            "--stop-file", str(self.paths.stop_file),
        ]
        if settings.get("buckets"):
            argv += ["--buckets", str(self.paths.buckets)]
        if resume:
            argv.append("--resume")
        return argv + extra

    def sync(self) -> bool:
        """Uploads the checkpoints and the logs; False, having said why, if that failed.

        The logs go up each time, so that a run the cap's `shutdown` ends, which records
        nothing, leaves them as they were at most a minute before."""
        try:
            if self.paths.checkpoints.is_dir():
                self.s3.sync_up(self.paths.checkpoints, self.url("checkpoints/"))
            self.put_logs()
            return True
        except (AwsError, OSError, subprocess.TimeoutExpired) as error:
            log(f"the sync failed, and will be tried again: {error}")
            return False

    def solve(self, argv: List[str]) -> int:
        """Runs the solver, syncing as it goes; its exit code."""
        log("$ " + " ".join(argv))
        with open(self.paths.log, "ab") as out:
            process = self.popen(argv, cwd=self.paths.src, stdout=out, stderr=subprocess.STDOUT)
            synced = time.monotonic()
            while True:
                try:
                    code = process.wait(timeout=self.poll_seconds)
                    break
                except subprocess.TimeoutExpired:
                    notice = self.paths.interrupted.exists()
                    every = self.notice_sync_seconds if notice else self.sync_seconds
                    if time.monotonic() - synced >= every:
                        self.sync()
                        synced = time.monotonic()
        log(f"the solver exited with {code}")
        return code

    def status(self, outcome: str, **fields) -> dict:
        status = {
            "outcome": outcome,
            "iterations": newest_checkpoint(self.paths.checkpoints),
            "target": self.target,
            "instance": self.instance,
            "finished": now_iso(),
        }
        status.update(fields)
        return status

    def outcome(self, code: int) -> dict:
        newest = newest_checkpoint(self.paths.checkpoints)
        if code == 0 and newest == self.target:
            return self.status("done")
        if self.paths.interrupted.exists():
            return self.status("interrupted", exit_code=code)
        if self.paths.capped.exists():
            return self.status("capped", exit_code=code)
        if code == 0:
            return self.status("stopped", exit_code=code)
        return self.status("failed", exit_code=code, log_tail=self.log_tail())

    def log_tail(self) -> List[str]:
        if not self.paths.log.exists():
            return []
        lines = self.paths.log.read_text(errors="replace").splitlines()
        return lines[-LOG_TAIL_LINES:]

    def put_logs(self) -> None:
        if self.paths.log.exists():
            self.s3.put(self.paths.log, self.url(f"logs/{self.instance}.log"))
        if self.paths.boot_log.exists():
            self.s3.put(self.paths.boot_log, self.url(f"logs/{self.instance}-boot.log"))

    def keep_status(self, text: str) -> None:
        """Keeps the status where the watchdog looks; best effort, as S3's copy matters more."""
        try:
            self.paths.status.parent.mkdir(parents=True, exist_ok=True)
            self.paths.status.write_text(text)
        except OSError as error:
            log(f"could not keep the status in {self.paths.status}: {error}")

    def run(self) -> Optional[dict]:
        """The run; its status, or None if the run was done already."""
        status = self.s3.read(self.url("status.json"))
        if status is not None and json.loads(status).get("outcome") == "done":
            log("the run is done already: nothing to solve")
            self.keep_status(status)
            return None
        text = self.s3.read(self.url("run.json"))
        if text is None:
            raise AwsError(f"there is no {self.url('run.json')}")
        settings = json.loads(text)
        self.target = int(settings["iterations"])
        solver = self.solver or self.build()
        if settings.get("buckets"):
            self.s3.sync_down(f"s3://{self.bucket}/{settings['buckets']}/", self.paths.buckets)
        newest = self.fetch_checkpoints()
        if settings.get("idle_test"):
            # A test of the watchdog: the runner waits, using no CPU, as a hung run would, and
            # only the watchdog ends the instance, or the cap.
            log("idle test: waiting for the watchdog")
            while not self.stop_requested():
                self.sleep(30)
            return self.outcome(code=0)
        if self.stop_requested():
            log("asked to stop before the solve started")
            return self.outcome(code=0)
        code = self.solve(self.solver_argv(solver, settings, resume=newest is not None))
        synced = self.sync()
        for _ in range(2):
            if synced:
                break
            self.sleep(5)
            synced = self.sync()
        if not synced:
            # A run is done only once its last checkpoint is in S3; a relaunch goes on from the
            # last one there.
            return self.status("failed", exit_code=code, error="the last sync to S3 failed",
                               log_tail=self.log_tail())
        return self.outcome(code)

    def finish(self, status: Optional[dict]) -> None:
        """Writes the status and uploads the logs, as far as S3 allows."""
        try:
            if status is not None:
                text = json.dumps(status, indent=2) + "\n"
                self.keep_status(text)
                self.s3.write(self.url("status.json"), text)
                log(f"status: {status['outcome']} at {status['iterations']} iterations")
            self.put_logs()
        except (AwsError, OSError, subprocess.TimeoutExpired) as error:
            log(f"could not record the run's end in S3: {error}")


def execute(runner: Runner, shutdown: Callable[[str], None] = shutdown) -> Optional[dict]:
    """Runs `runner`, records how the run ended, and shuts down whatever happened."""
    status: Optional[dict] = None
    try:
        status = runner.run()
    except Exception as error:  # noqa: BLE001 - every failure is recorded, then shuts down
        traceback.print_exc()
        status = runner.status(
            "failed", error=f"{type(error).__name__}: {error}", log_tail=runner.log_tail()
        )
    finally:
        runner.finish(status)
        outcome = status["outcome"] if status else "nothing left to solve"
        log(f"shutting down: {outcome}")
        shutdown(outcome)
    return status


def parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--bucket", required=True)
    parser.add_argument("--run", required=True)
    parser.add_argument("--work", type=Path, default=Path("/opt/pk"))
    parser.add_argument("--stop-file", type=Path, default=Path("/run/pk/stop"))
    parser.add_argument("--interrupted", type=Path, default=Path("/run/pk/interrupted"))
    parser.add_argument("--capped", type=Path, default=Path("/run/pk/capped"))
    parser.add_argument("--boot-log", type=Path, default=Path("/var/log/cloud-init-output.log"))
    return parser


def main(argv: Optional[list] = None) -> int:
    args = parser().parse_args(argv)
    paths = Paths(args.work, args.stop_file, args.interrupted, args.capped, args.boot_log)
    runner = Runner(S3(), args.bucket, args.run, paths, Imds().instance_id() or "unknown")
    status = execute(runner)
    return 0 if status is None or status["outcome"] != "failed" else 1


if __name__ == "__main__":
    sys.exit(main())
