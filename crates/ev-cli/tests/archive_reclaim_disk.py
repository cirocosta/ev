"""Run with the pinned baseline ev executable; uses only disposable state."""

import contextlib
import hashlib
import http.client
import itertools
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time


@contextlib.contextmanager
def server(binary, root):
    state = root / "state"
    sock = state / "ev.sock"

    class Connection(http.client.HTTPConnection):
        def connect(self):
            self.sock = socket.socket(socket.AF_UNIX)
            self.sock.settimeout(self.timeout)
            self.sock.connect(str(sock))

    def request(method, path, body=None):
        with contextlib.closing(Connection("localhost", timeout=10)) as conn:
            conn.request(
                method,
                path,
                body,
                {"X-Ev-Client": "fixture", "Content-Type": "application/json"},
            )
            reply = conn.getresponse()
            return reply.status, reply.read()

    env = {
        **os.environ,
        "HOME": str(root),
        "EV_HOME": str(root / "config"),
        "EV_STATE": str(state),
    }
    with subprocess.Popen(
        [binary, "serve", "--tailscale=false", "--mdns=false"], env=env, cwd=root
    ) as proc:
        try:
            for _ in range(200):
                try:
                    if request("GET", "/v1/info")[0] == 200:
                        break
                except OSError:
                    if proc.poll() is not None:
                        raise
                time.sleep(0.025)
            else:
                raise RuntimeError("disposable server did not start")
            yield request
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()


def case(binary, terminal, torn, delete, fenced, reader=None):
    sid = "a" * 32
    route = "/v1/sessions/" + sid
    with tempfile.TemporaryDirectory(prefix="ev-reclaim-") as directory:
        root = Path(directory)
        journals = root / "state/sessions"
        journal = journals / (sid + ".jsonl")
        with server(binary, root) as request:
            status, body = request(
                "POST",
                "/v1/volume-sessions",
                json.dumps(
                    {
                        "id": sid,
                        "inputs": [],
                        "settings": {
                            "provider": "codex",
                            "model": "m",
                            "permissions": "ask",
                        },
                    }
                ),
            )
            assert (
                status == 200 and json.loads(body.splitlines()[-1])["type"] == "result"
            ), body
        lines = [json.loads(line) for line in journal.read_bytes().splitlines()]
        binding = lines[-1]["workspace_ready"]["creation_ownership"]
        stamp = lines[-1]["time"]

        def append(kind, data):
            lines.append(
                {"seq": len(lines) + 1, "time": stamp, "type": kind, kind: data}
            )

        choice = {"version": 1, "binding": binding} if fenced else False
        append("close", {"archive": {"expected_turn": "", "keep_workspace": choice}})
        if terminal:
            if fenced:
                for phase in ("armed", "retired"):
                    append("archive", {"reclaim_phase": phase, "complete": False})
                append("archive", {"reclaim_phase": "reclaimed", "complete": True})
            else:
                append("archive", {"complete": True})
        data = b"".join(json.dumps(line).encode() + b"\n" for line in lines)
        journal.write_bytes(data + (b'{"type":' if torn else b""))
        path = Path(binding["path"])
        tomb = (
            path.parents[2]
            / "dead"
            / ("reclaim-v1-" + binding["handle"] + "-" + binding["generation"])
        )
        companion = hashlib.sha256(b"ev companion\0" + sid.encode()).hexdigest()[:32]
        files = [
            journals / "companions" / (companion + ".jsonl"),
            journals / (sid + ".blobs") / "image",
            path / "replacement",
            tomb / "original",
        ]
        for file in files:
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_bytes(file.name.encode())
        before = {file: file.read_bytes() for file in [journal, *files]}
        with server(binary, root) as request:
            status, body = (
                request("DELETE", route)
                if delete
                else request("PUT", route + "/archive")
            )
            if fenced:
                assert status == 400 and b"invalid payload" in body, (status, body)
                assert {file: file.read_bytes() for file in before} == before
            else:
                assert 200 <= status < 300, (status, body)
                assert journal.exists() != delete
        if reader and fenced:
            with server(reader, root) as request:
                status, body = request("GET", route)
                assert status == 200 and json.loads(body)["status"] == "closed", (
                    status,
                    body,
                )
        print(f"ok: {terminal=} {torn=} {delete=} {fenced=}", flush=True)


if __name__ == "__main__":
    baseline = str(Path(sys.argv[1]).resolve(strict=True))
    reader = str(Path(sys.argv[2]).resolve(strict=True))
    for terminal, torn, delete in itertools.product((False, True), repeat=3):
        case(baseline, terminal, torn, delete, fenced=True, reader=reader)
    for delete in (False, True):
        case(baseline, True, False, delete, fenced=False)
