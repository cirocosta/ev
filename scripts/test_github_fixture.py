import json
import runpy
import threading
import unittest
from contextlib import closing
from http.client import HTTPConnection
from http.server import ThreadingHTTPServer
from pathlib import Path


class GitHubFixtureTests(unittest.TestCase):
    def test_merging_a_pull_only_closes_that_pull(self):
        fixture = runpy.run_path(str(Path(__file__).with_name("github-fixture.py")))
        repo = fixture["REPO"]
        with ThreadingHTTPServer(("127.0.0.1", 0), fixture["Handler"]) as server:
            # avoid waiting for the default half-second shutdown poll.
            thread = threading.Thread(
                target=server.serve_forever, kwargs={"poll_interval": 0.05}, daemon=True
            )
            thread.start()
            try:

                def request(method, path, expected, body=None):
                    with closing(
                        HTTPConnection("127.0.0.1", server.server_port, timeout=3)
                    ) as conn:
                        conn.request(
                            method,
                            repo + path,
                            None if body is None else json.dumps(body),
                        )
                        response = conn.getresponse()
                        value = json.load(response)
                    self.assertEqual(response.status, expected, value)
                    return value

                def numbers(path):
                    return {row["number"] for row in request("GET", path, 200)}

                self.assertIn(42, numbers("/pulls?state=open"))
                with self.subTest(merge="stale head"):
                    request("PUT", "/pulls/42/merge", 409, {"sha": "0" * 40})
                    self.assertIn(42, numbers("/pulls?state=open"))
                    self.assertNotIn(42, numbers("/pulls?state=closed"))

                merge = request("PUT", "/pulls/42/merge", 200, {"sha": fixture["HEAD"]})
                self.assertTrue(merge["merged"])
                self.assertNotIn(42, numbers("/pulls?state=open"))
                self.assertIn(42, numbers("/pulls?state=closed"))
                with self.subTest(view="issues"):
                    self.assertNotIn(42, numbers("/issues?state=open"))
                    self.assertIn(42, numbers("/issues?state=closed"))
                with self.subTest(view="new pull"):
                    pull = request(
                        "POST",
                        "/pulls",
                        201,
                        {"title": "Another change", "head": "topic", "base": "main"},
                    )
                    self.assertEqual(pull["state"], "open")
                    self.assertFalse(pull.get("merged"))
                    self.assertIsNone(pull.get("merged_at"))
                    self.assertIsNone(pull.get("merged_by"))
                    self.assertIsNone(pull.get("merge_commit_sha"))
                    self.assertIn(pull["number"], numbers("/pulls?state=open"))
            finally:
                server.shutdown()
                thread.join(timeout=3)
                self.assertFalse(thread.is_alive())
