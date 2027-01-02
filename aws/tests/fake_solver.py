"""A stand-in for `solver solve-preflop` in the runner's tests.

It counts iterations a tick at a time, and writes its checkpoints as the solver does: under a
temporary name, then renamed to `checkpoint-NNNNNNNNNNNN.pkc`, with the strategy file beside it,
keeping the last two. It resumes from the newest, refuses a folder of checkpoints without
`--resume`, and stops on its stop file with a checkpoint, removing the file, as the solver does.
`--exit-code` makes it fail after its first checkpoint, and `--stop-seconds` makes the
checkpoint on a stop take that long, as a real one does.
"""

import argparse
import sys
import time
from pathlib import Path


def retry(action):
    """On Windows a file another process has open cannot be replaced or removed, and the
    test's stand-in for S3 may be copying it; on Linux, where the runner runs, nothing waits."""
    for _ in range(100):
        try:
            return action()
        except PermissionError:
            time.sleep(0.01)
    return action()


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("command", choices=["solve-preflop"])
    parser.add_argument("--config", required=True)
    parser.add_argument("--iterations", type=int, required=True)
    parser.add_argument("--checkpoint-dir", type=Path, required=True)
    parser.add_argument("--stop-file", type=Path, required=True)
    parser.add_argument("--buckets", type=Path)
    parser.add_argument("--resume", action="store_true")
    parser.add_argument("--step", type=int, default=1000)
    parser.add_argument("--tick", type=float, default=0.01)
    parser.add_argument("--checkpoint-every", type=int, default=5000)
    parser.add_argument("--exit-code", type=int, default=0)
    parser.add_argument("--stop-seconds", type=float, default=0.0)
    args = parser.parse_args()
    print("argv " + " ".join(sys.argv[1:]), flush=True)
    if args.stop_file.exists():
        print(f"solver: the stop file {args.stop_file} is there already", file=sys.stderr)
        return 1
    folder = args.checkpoint_dir
    folder.mkdir(parents=True, exist_ok=True)
    existing = sorted(int(p.name[11:23]) for p in folder.glob("checkpoint-*.pkc"))
    at = 0
    if args.resume:
        if not existing:
            print("solver: there is no checkpoint to resume", file=sys.stderr)
            return 1
        at = existing[-1]
        print(f"Resumed at {at}", flush=True)
    elif existing:
        print("solver: the folder already holds checkpoints", file=sys.stderr)
        return 1

    def save() -> None:
        temporary = folder / f".checkpoint-{at:012d}.pkc.tmp"
        temporary.write_text(f"{at}\n")
        retry(lambda: temporary.replace(folder / f"checkpoint-{at:012d}.pkc"))
        retry(lambda: (folder / f"strategy-{at:012d}.json.zst").write_text(f"{at}\n"))
        for old in sorted(folder.glob("checkpoint-*.pkc"))[:-2]:
            retry(old.unlink)
            strategy = folder / old.name.replace("checkpoint-", "strategy-").replace(
                ".pkc", ".json.zst")
            if strategy.exists():
                retry(strategy.unlink)
        print(f"checkpoint {at}", flush=True)

    while at < args.iterations:
        if args.stop_file.exists():
            # A checkpoint takes time; the runner syncs meanwhile.
            time.sleep(args.stop_seconds)
            save()
            args.stop_file.unlink()
            print(f"Stopped at {at}", flush=True)
            return 0
        time.sleep(args.tick)
        at = min(args.iterations, at + args.step)
        if at % args.checkpoint_every == 0 and at < args.iterations:
            save()
            if args.exit_code:
                print("solver: failed", file=sys.stderr, flush=True)
                return args.exit_code
    save()
    print(f"Done at {at}", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
