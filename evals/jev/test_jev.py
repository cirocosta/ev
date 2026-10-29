import io
import json
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer, ThreadingHTTPServer
from pathlib import Path
from unittest.mock import patch

from run import gate, main, question, trial, validate


def response(label="passing", confidence=0.9):
    return {
        "model": "jev-1.14.0",
        "usage": {"input_tokens": 1, "output_tokens": 1},
        "answers": {
            "route": {
                "type": "choice",
                "choice": label,
                "confidence": confidence,
                "probabilities": {
                    key: 1.0 if key == label else 0.0
                    for key in ("passing", "failing", "unknown")
                },
            }
        },
    }


class JevTests(unittest.TestCase):
    def test_gate_abstains_on_missing_unknown_and_low_confidence(self):
        for answer in [
            None,
            {"choice": "unknown", "confidence": 1.0},
            {"choice": "passing", "confidence": 0.79},
        ]:
            self.assertEqual(gate(answer), "abstain")
        self.assertEqual(gate(validate(response())), "passing")
        self.assertEqual(gate(validate(response("failing"))), "failing")

    def test_invalid_responses_are_not_decisions(self):
        values = [None, [], {}, {"model": "x", "answers": [], "usage": {}}]
        for field, value in [
            ("confidence", True),
            ("confidence", 1.1),
            ("confidence", float("nan")),
            ("confidence", 10**400),
            ("probabilities", {"passing": 10**400, "failing": 0, "unknown": 0}),
            ("choice", "invented"),
            ("probabilities", []),
            ("score", 0.5),
        ]:
            item = response()
            item["answers"]["route"][field] = value
            values.append(item)
        for value in values:
            with self.subTest(value=value), self.assertRaises((ValueError, TypeError)):
                validate(value)

    def test_profiles_change_examples_not_cases_or_oracle(self):
        config = json.loads(Path(__file__).with_name("cases.json").read_text())
        self.assertEqual(len(config["cases"]), 8)
        self.assertEqual(len({c["id"] for c in config["cases"]}), 8)
        for profile, count in [("zero", 0), ("one", 1), ("three", 3), ("crossover", 3)]:
            q = question(config, profile)
            self.assertEqual(q["instructions"].count("Example evidence:"), count)
            self.assertEqual(q["criteria"], config["criteria"])

    def test_duplicate_profiles_rejected_before_network_or_artifacts(self):
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory) / "new"
            with (
                patch(
                    "sys.argv",
                    [
                        "run.py",
                        "--profiles",
                        "zero,zero",
                        "--out",
                        str(out),
                        "--run",
                        "--disposable-vm",
                    ],
                ),
                patch("sys.stderr", new_callable=io.StringIO),
                patch("run.trial") as send,
                self.assertRaises(SystemExit) as error,
            ):
                main()
            self.assertEqual(error.exception.code, 2)
            send.assert_not_called()
            self.assertFalse(out.exists())

    def test_fatal_worker_cleanup_stops_admission_after_inflight_pair(self):
        config = json.loads(Path(__file__).with_name("cases.json").read_text())
        admitted = threading.Barrier(2)

        def fatal(*_args):
            admitted.wait(timeout=2)
            raise RuntimeError("request worker could not be reaped; stop the eval")

        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory) / "new"
            with (
                patch(
                    "sys.argv",
                    ["run.py", "--out", str(out), "--run", "--disposable-vm"],
                ),
                patch.dict("os.environ", {"TYPESAFE_API_KEY": "fixture-key"}),
                patch("run.request_once", side_effect=fatal) as send,
                self.assertRaisesRegex(RuntimeError, "could not be reaped"),
            ):
                main()
            self.assertEqual(send.call_count, 2)
            self.assertFalse((out / "results.json").exists())
        self.assertGreater(len(config["cases"]), 2)

    def test_redirects_never_forward_credentials(self):
        hits = []

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                self.send_response(302)
                self.send_header("Location", "/target")
                self.end_headers()

            def do_GET(self):
                hits.append(self.headers.get("Authorization"))
                body = json.dumps(response()).encode()
                self.send_response(200)
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *_args):
                pass

        server = HTTPServer(("127.0.0.1", 0), Handler)
        thread = threading.Thread(
            target=server.serve_forever, kwargs={"poll_interval": 0.01}
        )
        thread.start()
        try:
            config = json.loads(Path(__file__).with_name("cases.json").read_text())
            with (
                tempfile.TemporaryDirectory() as directory,
                patch("run.ENDPOINT", f"http://127.0.0.1:{server.server_port}/start"),
            ):
                row = trial(
                    config, config["cases"][0], "zero", Path(directory), "fixture-key"
                )
            self.assertFalse(row["valid"])
            self.assertEqual(row["route"], "abstain")
            self.assertEqual(hits, [])
        finally:
            server.shutdown()
            server.server_close()
            thread.join(timeout=2)

    def test_overall_deadline_stops_a_slow_drip_response(self):
        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                self.send_response(200)
                self.end_headers()
                try:
                    for _ in range(30):
                        self.wfile.write(b" ")
                        self.wfile.flush()
                        time.sleep(0.05)
                except (BrokenPipeError, ConnectionResetError):
                    pass

            def log_message(self, *_args):
                pass

        server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        thread = threading.Thread(
            target=server.serve_forever, kwargs={"poll_interval": 0.01}
        )
        thread.start()
        try:
            config = json.loads(Path(__file__).with_name("cases.json").read_text())
            with (
                tempfile.TemporaryDirectory() as directory,
                patch("run.ENDPOINT", f"http://127.0.0.1:{server.server_port}/"),
                patch("run.REQUEST_TIMEOUT", 0.5, create=True),
            ):
                started = time.monotonic()
                row = trial(
                    config, config["cases"][0], "zero", Path(directory), "fixture-key"
                )
                elapsed = time.monotonic() - started
            self.assertLess(elapsed, 1.2)
            self.assertIn("overall deadline", row["error"])
            self.assertFalse(row["valid"])
            self.assertEqual(row["route"], "abstain")
        finally:
            server.shutdown()
            server.server_close()
            thread.join(timeout=2)

    def test_local_success_survives_worker_transport(self):
        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                body = json.dumps(response()).encode()
                self.send_response(200)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *_args):
                pass

        server = HTTPServer(("127.0.0.1", 0), Handler)
        thread = threading.Thread(
            target=server.serve_forever, kwargs={"poll_interval": 0.01}
        )
        thread.start()
        try:
            config = json.loads(Path(__file__).with_name("cases.json").read_text())
            with (
                tempfile.TemporaryDirectory() as directory,
                patch("run.ENDPOINT", f"http://127.0.0.1:{server.server_port}/"),
            ):
                row = trial(
                    config, config["cases"][0], "zero", Path(directory), "fixture-key"
                )
            self.assertTrue(row["valid"])
            self.assertTrue(row["correct"])
            self.assertEqual(row["route"], "passing")
        finally:
            server.shutdown()
            server.server_close()
            thread.join(timeout=2)

    def test_model_bytes_and_usage_i64_bounds(self):
        for field, value in [("model", "é" * 65), ("input_tokens", 1 << 63)]:
            item = response()
            if field == "model":
                item["model"] = value
            else:
                item["usage"][field] = value
            with self.subTest(field=field), self.assertRaises(ValueError):
                validate(item)

    def test_distribution_requires_all_labels_and_selected_maximum(self):
        item = response()
        item["answers"]["route"]["probabilities"] = {
            "passing": 0.4,
            "failing": 0.6,
            "unknown": 0,
        }
        with self.assertRaises(ValueError):
            validate(item)
        item["answers"]["route"]["choice"] = "failing"
        self.assertEqual(validate(item)["choice"], "failing")


if __name__ == "__main__":
    unittest.main()
