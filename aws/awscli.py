"""The AWS CLI on the laptop: a profile and a region, and answers parsed from JSON.

The CLI is used rather than an SDK so that the sign-in is the one `aws login --profile skein`
gives, with nothing to install.
"""

from __future__ import annotations

import json
import subprocess
from typing import Any, Callable, Optional


class AwsError(RuntimeError):
    pass


class Aws:
    def __init__(
        self,
        profile: Optional[str],
        region: str,
        run: Callable[..., subprocess.CompletedProcess] = subprocess.run,
    ):
        self.profile = profile
        self.region = region
        self._run = run

    def argv(self, args: tuple, region: Optional[str] = None) -> list:
        argv = ["aws", *args, "--region", region or self.region, "--output", "json"]
        if self.profile:
            argv += ["--profile", self.profile]
        return argv

    def __call__(self, *args: str, region: Optional[str] = None) -> Any:
        """Runs `aws ARGS`; its JSON answer, or None if it printed nothing."""
        argv = self.argv(args, region)
        result = self._run(argv, capture_output=True, text=True)
        if result.returncode != 0:
            raise AwsError(f"`aws {' '.join(args[:2])}` failed: {result.stderr.strip()}")
        return json.loads(result.stdout) if result.stdout.strip() else None

    def ok(self, *args: str) -> bool:
        """Whether `aws ARGS` succeeds, for a check such as `s3api head-bucket`."""
        result = self._run(self.argv(args), capture_output=True, text=True)
        return result.returncode == 0
