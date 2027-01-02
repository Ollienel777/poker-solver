"""The instance metadata service, IMDSv2: a session token from a PUT, then GETs that carry it.

The launch requires tokens (`HttpTokens=required`), so a GET without one is refused with 401.
A token that has expired is refused the same way, and is fetched again.
"""

from __future__ import annotations

import urllib.error
import urllib.request
from typing import Optional, Tuple

ENDPOINT = "http://169.254.169.254"
TOKEN_TTL_SECONDS = 21600

# The service is never reached through a proxy, whatever the environment says.
_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


class Imds:
    def __init__(self, endpoint: str = ENDPOINT, timeout: float = 2.0):
        self.endpoint = endpoint.rstrip("/")
        self.timeout = timeout
        self._token: Optional[str] = None

    def _token_now(self) -> str:
        if self._token is None:
            request = urllib.request.Request(
                self.endpoint + "/latest/api/token",
                method="PUT",
                headers={"X-aws-ec2-metadata-token-ttl-seconds": str(TOKEN_TTL_SECONDS)},
            )
            with _OPENER.open(request, timeout=self.timeout) as response:
                self._token = response.read().decode()
        return self._token

    def get(self, path: str) -> Tuple[int, str]:
        """The status and body of `path`, such as `/latest/meta-data/instance-id`.

        A 404 is an answer, not an error: it is how the service says there is no spot notice.
        Connection errors raise `OSError`.
        """
        for attempt in range(2):
            request = urllib.request.Request(
                self.endpoint + path,
                headers={"X-aws-ec2-metadata-token": self._token_now()},
            )
            try:
                with _OPENER.open(request, timeout=self.timeout) as response:
                    return response.status, response.read().decode()
            except urllib.error.HTTPError as error:
                if error.code == 401 and attempt == 0:
                    self._token = None
                    continue
                return error.code, error.read().decode(errors="replace")
        raise AssertionError("unreachable")

    def instance_id(self) -> Optional[str]:
        """This instance's id, or None if the service does not answer."""
        try:
            status, body = self.get("/latest/meta-data/instance-id")
        except OSError:
            return None
        return body.strip() if status == 200 else None
