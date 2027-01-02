"""The spot interruption handler: checkpoints the solve on the two-minute notice.

It asks the instance metadata for `/latest/meta-data/spot/instance-action` every few seconds.
The answer is 404 until EC2 decides to take the instance back, and then, about two minutes
before it does, 200 with `{"action": "terminate", "time": "..."}`. On that notice the handler
writes the flag file, which tells the runner to sync to S3 every few seconds, and then the
stop file, on which `solver solve-preflop --stop-file` stops between iterations, writes a
checkpoint and ends. On #68's laptop a config A checkpoint and its strategy file took about
45 s, which fits inside the notice. Then it exits: the notice is given once.

On an on-demand instance the answer stays 404, and the handler only polls. If the service
does not answer, the handler says so and keeps asking.

    python3 spot.py --stop-file /run/pk/stop --flag /run/pk/interrupted
"""

from __future__ import annotations

import argparse
import sys
import time
from pathlib import Path
from typing import Callable, Optional

from imds import ENDPOINT, Imds

NOTICE = "/latest/meta-data/spot/instance-action"


def log(message: str) -> None:
    print(f"pk-spot: {message}", flush=True)


def check(imds: Imds) -> Optional[str]:
    """The notice, if one has been given; None if not, or if the service did not answer."""
    try:
        status, body = imds.get(NOTICE)
    except OSError as error:
        log(f"the metadata service did not answer: {error}")
        return None
    if status == 200:
        return body
    if status != 404:
        log(f"the metadata service answered {status} for the spot notice")
    return None


def on_notice(notice: str, stop_file: Path, flag: Path) -> None:
    """Asks the runner to sync often and the solver to checkpoint and stop."""
    log(f"spot interruption notice: {notice}")
    flag.parent.mkdir(parents=True, exist_ok=True)
    flag.write_text(notice + "\n")
    stop_file.parent.mkdir(parents=True, exist_ok=True)
    stop_file.write_text("spot interruption notice\n")


def watch(
    imds: Imds,
    stop_file: Path,
    flag: Path,
    poll_seconds: float = 5.0,
    sleep: Callable[[float], None] = time.sleep,
    polls: Optional[int] = None,
) -> bool:
    """Polls until a notice, then acts on it and returns True; or False after `polls` polls."""
    count = 0
    while polls is None or count < polls:
        notice = check(imds)
        if notice is not None:
            on_notice(notice, stop_file, flag)
            return True
        count += 1
        sleep(poll_seconds)
    return False


def parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--stop-file", type=Path, required=True)
    parser.add_argument("--flag", type=Path, required=True)
    parser.add_argument("--poll-seconds", type=float, default=5.0)
    parser.add_argument("--endpoint", default=ENDPOINT)
    return parser


def main(argv: Optional[list] = None) -> int:
    args = parser().parse_args(argv)
    log(f"watching {args.endpoint}{NOTICE} every {args.poll_seconds:g} s")
    watch(Imds(args.endpoint), args.stop_file, args.flag, args.poll_seconds)
    return 0


if __name__ == "__main__":
    sys.exit(main())
