"""The spot interruption handler, against a mock of the instance metadata service."""

import json
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import _paths
import spot
from imds import Imds

NOTICE = {"action": "terminate", "time": "2026-12-28T12:02:00Z"}


class MockImds:
    """IMDSv2 as EC2 serves it: a token from a PUT with a TTL header, GETs that must carry a
    live token, 404 at the spot notice's path until a notice is given."""

    def __init__(self):
        self.notice = None
        self.tokens = set()
        self.issued = 0
        self.gets = []
        self.lock = threading.Lock()
        mock = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def reply(self, status, body=""):
                data = body.encode()
                self.send_response(status)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def do_PUT(self):
                if self.path != "/latest/api/token":
                    return self.reply(404)
                if not self.headers.get("X-aws-ec2-metadata-token-ttl-seconds"):
                    return self.reply(400)
                with mock.lock:
                    mock.issued += 1
                    token = f"token-{mock.issued}"
                    mock.tokens.add(token)
                self.reply(200, token)

            def do_GET(self):
                token = self.headers.get("X-aws-ec2-metadata-token")
                with mock.lock:
                    mock.gets.append((self.path, token))
                    live = token in mock.tokens
                    notice = mock.notice
                if not live:
                    return self.reply(401)
                if self.path == "/latest/meta-data/instance-id":
                    return self.reply(200, "i-0123456789abcdef0")
                if self.path == spot.NOTICE and notice is not None:
                    return self.reply(200, json.dumps(notice))
                self.reply(404)

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.endpoint = f"http://127.0.0.1:{self.server.server_address[1]}"
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def expire_tokens(self):
        with self.lock:
            self.tokens.clear()

    def close(self):
        self.server.shutdown()
        self.server.server_close()


class SpotHandlerTest(unittest.TestCase):
    def setUp(self):
        self.mock = MockImds()
        self.addCleanup(self.mock.close)
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.dir = Path(folder.name)
        self.stop = self.dir / "run" / "stop"
        self.flag = self.dir / "run" / "interrupted"

    def test_the_notice_writes_the_flag_and_the_stop_file_with_a_token_on_every_request(self):
        imds = Imds(self.mock.endpoint)
        done = []
        thread = threading.Thread(
            target=lambda: done.append(spot.watch(imds, self.stop, self.flag, poll_seconds=0.01))
        )
        thread.start()
        time.sleep(0.2)
        self.assertFalse(self.stop.exists(), "no stop before the notice")
        polls_before = len(self.mock.gets)
        self.assertGreater(polls_before, 3)
        self.mock.notice = NOTICE
        thread.join(timeout=5)
        self.assertFalse(thread.is_alive(), "the handler returns on the notice")
        self.assertEqual(done, [True])
        self.assertTrue(self.stop.exists())
        self.assertEqual(json.loads(self.flag.read_text()), NOTICE)
        self.assertTrue(all(token for _, token in self.mock.gets), "every GET has a token")
        self.assertEqual(self.mock.issued, 1, "one token serves every poll")
        self.assertTrue(all(path == spot.NOTICE for path, _ in self.mock.gets))

    def test_an_expired_token_is_fetched_again(self):
        imds = Imds(self.mock.endpoint)
        self.assertIsNone(spot.check(imds))
        self.mock.expire_tokens()
        self.mock.notice = NOTICE
        self.assertEqual(json.loads(spot.check(imds)), NOTICE)
        self.assertEqual(self.mock.issued, 2)

    def test_an_on_demand_instance_only_polls(self):
        polled = spot.watch(Imds(self.mock.endpoint), self.stop, self.flag, poll_seconds=0,
                            polls=5)
        self.assertFalse(polled)
        self.assertFalse(self.stop.exists())
        self.assertFalse(self.flag.exists())
        self.assertEqual(len(self.mock.gets), 5)

    def test_a_service_that_does_not_answer_is_asked_again(self):
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            port = probe.getsockname()[1]
        # Nothing listens on the port now.
        imds = Imds(f"http://127.0.0.1:{port}", timeout=0.5)
        self.assertIsNone(spot.check(imds))
        self.assertFalse(spot.watch(imds, self.stop, self.flag, poll_seconds=0, polls=2))

    def test_the_script_exits_once_the_notice_has_stopped_the_solve(self):
        process = subprocess.Popen(
            [sys.executable, str(_paths.INSTANCE / "spot.py"), "--stop-file", str(self.stop),
             "--flag", str(self.flag), "--poll-seconds", "0.05", "--endpoint",
             self.mock.endpoint],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        )
        try:
            time.sleep(0.5)
            self.assertIsNone(process.poll(), "it polls until the notice")
            self.mock.notice = NOTICE
            output, _ = process.communicate(timeout=10)
        finally:
            if process.poll() is None:
                process.kill()
        self.assertEqual(process.returncode, 0, output)
        self.assertIn("spot interruption notice", output)
        self.assertTrue(self.stop.exists())
        self.assertTrue(self.flag.exists())


if __name__ == "__main__":
    unittest.main()
