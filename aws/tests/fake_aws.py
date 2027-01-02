"""A stand-in for the AWS CLI's `aws s3 cp FILE s3://BUCKET/KEY`, for the watchdog's record.

    python fake_aws.py ROOT MODE s3 cp FILE s3://BUCKET/KEY --only-show-errors

With MODE `ok` it copies FILE to ROOT/BUCKET/KEY; with `fail` it refuses, as S3 would without
the right; with `hang` it waits a minute, as an upload whose network is gone would.
"""

import shutil
import sys
import time
from pathlib import Path


def main() -> int:
    root, mode, *args = sys.argv[1:]
    if mode == "hang":
        time.sleep(60)
        return 0
    if mode == "fail":
        print("upload failed: An error occurred (AccessDenied)", file=sys.stderr)
        return 1
    assert args[:2] == ["s3", "cp"] and args[3].startswith("s3://"), args
    target = Path(root) / args[3][len("s3://"):]
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(args[2], target)
    return 0


if __name__ == "__main__":
    sys.exit(main())
