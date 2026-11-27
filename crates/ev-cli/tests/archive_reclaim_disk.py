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

    def request(method, path, body=None, first_record=False):
        with contextlib.closing(Connection("localhost", timeout=10)) as conn:
            conn.request(
                method,
                path,
                body,
                {"X-Ev-Client": "fixture", "Content-Type": "application/json"},
            )
            reply = conn.getresponse()
            return reply.status, reply.readline() if first_record else reply.read()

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


def case(binary, phase, torn, action, fenced, reader=None, candidate=False, held=False):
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

        if held:
            append(
                "goal", {"action": "set", "id": "c" * 32, "objective": "held fixture"}
            )
        choice = {"version": 1, "binding": binding} if fenced else False
        if fenced or action not in ("claim", "mail"):
            append(
                "close", {"archive": {"expected_turn": "", "keep_workspace": choice}}
            )
        if fenced:
            for step in ("armed", "retired", "reclaimed"):
                append(
                    "archive", {"reclaim_phase": step, "complete": step == "reclaimed"}
                )
                if step == phase:
                    break
        elif action not in ("claim", "mail"):
            append("archive", {"complete": True})
        data = b"".join(json.dumps(line).encode() + b"\n" for line in lines)

        path = Path(binding["path"])
        (path / "original").write_bytes(b"original workspace bytes")
        tomb = (
            path.parents[2]
            / "dead"
            / ("reclaim-v1-" + binding["handle"] + "-" + binding["generation"])
        )
        if phase in ("retired", "reclaimed") and fenced:
            path.parent.rename(tomb)
            os.setxattr(tomb, "user.ev.reclaim-v1", binding["generation"].encode())
            if phase == "reclaimed":
                import shutil

                shutil.rmtree(tomb)
            donor = "d" * 32
            volume_route = "/v1/volumes/" + binding["handle"]
            with server(binary, root) as request:
                status, body = request(
                    "POST",
                    "/v1/volume-sessions",
                    json.dumps(
                        {
                            "id": donor,
                            "inputs": [],
                            "settings": {
                                "provider": "codex",
                                "model": "m",
                                "permissions": "ask",
                            },
                        }
                    ),
                )
                assert status == 200, (status, body)
                source = json.loads(body.splitlines()[-1])["result"]
                (Path(source["cwd"]) / "replacement").write_bytes(
                    b"replacement generation"
                )
                status, body = request("PUT", f"/v1/sessions/{donor}/archive")
                assert status == 200, (status, body)
                status, archive = request(
                    "GET", "/v1/volumes/" + source["volume"]["handle"] + "/archive"
                )
                assert status == 200, (status, archive)
                status, body = request("PUT", volume_route, archive)
                assert status == 200, (status, body)
                status, body = request("GET", volume_route)
                assert (
                    status == 200 and json.loads(body)["handle"] == binding["handle"]
                ), (status, body)
            assert (path.parent / "volume.json").is_file()
        journal.write_bytes(data + (b'{"type":' if torn else b""))
        companion = hashlib.sha256(b"ev companion\0" + sid.encode()).hexdigest()[:32]
        files = [
            journals / "companions" / (companion + ".jsonl"),
            journals / (sid + ".blobs") / "image",
            path / ("original" if phase == "armed" else "replacement"),
        ]
        for file in files:
            file.parent.mkdir(parents=True, exist_ok=True)
            if not file.exists():
                file.write_bytes(file.name.encode())

        def snapshot():
            return (
                {
                    str(file): file.read_bytes()
                    for base in (path.parents[2], journals / (sid + ".blobs"))
                    for file in base.rglob("*")
                    if file.is_file()
                },
                journal.read_bytes(),
                files[0].read_bytes(),
                tomb.exists(),
                (os.getxattr(tomb, "user.ev.reclaim-v1") if tomb.exists() else None),
            )

        before = snapshot()
        with server(binary, root) as request:
            if action == "claim":
                status, body = request(
                    "POST", route + "/commands", '{"type":"control.claim"}'
                )
            elif action == "mail":
                sender = "b" * 32
                mail_id = hashlib.sha256(
                    f"ev mail\0{sender}\0k\0{sid}".encode()
                ).hexdigest()[:32]
                status, body = request(
                    "POST",
                    f"/v1/peers/{sid}/mail",
                    json.dumps(
                        {
                            "id": mail_id,
                            "key": "k",
                            "from": {"machine": "laptop", "session": sender},
                            "to": {"machine": "", "session": sid},
                            "text": "fixture mail",
                            "evidence": [],
                        }
                    ),
                )
            else:
                method, suffix = {
                    "delete": ("DELETE", ""),
                    "archive": ("PUT", "/archive"),
                    "confirm": ("DELETE", "/archive/workspace"),
                }[action]
                status, body = request(method, route + suffix)
            if fenced:
                expected = (
                    (409, b"reclamation is disabled")
                    if candidate
                    else (400, b"invalid payload")
                )
                assert status == expected[0] and expected[1] in body, (status, body)
                assert snapshot() == before
            else:
                assert 200 <= status < 300, (status, body)
                assert journal.exists() == (action != "delete")
        if reader and fenced:
            with server(reader, root) as request:
                status, body = request("GET", route)
                assert status == 200 and json.loads(body)["status"] == "closed", (
                    status,
                    body,
                )
                assert "creation_ownership" not in json.loads(body)["provisioning"]
                if held:
                    assert json.loads(body)["settled"] is False
                status, body = request(
                    "GET",
                    route + f"/events?after={3 if held else 2}",
                    first_record=True,
                )
                assert status == 200 and b'"keep_workspace"' in body, (status, body)
                status, body = request("GET", "/v1/sessions")
                assert status == 200 and b"creation_ownership" not in body, (
                    status,
                    body,
                )
            assert snapshot() == before
        print(f"ok: {phase=} {torn=} {action=} {fenced=} {candidate=}", flush=True)


if __name__ == "__main__":
    baseline = str(Path(sys.argv[1]).resolve(strict=True))
    reader = str(Path(sys.argv[2]).resolve(strict=True))
    for phase, torn, action in itertools.product(
        ("armed", "retired", "reclaimed"),
        (False, True),
        ("archive", "delete", "confirm"),
    ):
        if action != "confirm":
            case(baseline, phase, torn, action, fenced=True, reader=reader)
        case(reader, phase, torn, action, fenced=True, candidate=True)
    for phase, torn, action in itertools.product(
        ("armed", "retired", "reclaimed"), (False, True), ("claim", "mail")
    ):
        case(reader, phase, torn, action, fenced=True, reader=reader, candidate=True)
    case(
        reader,
        "armed",
        True,
        "claim",
        fenced=True,
        reader=reader,
        candidate=True,
        held=True,
    )
    for action in ("claim", "mail"):
        case(reader, "legacy", False, action, fenced=False, candidate=True)
    for action in ("archive", "delete", "confirm"):
        case(baseline, "legacy", False, action, fenced=False)
        case(reader, "legacy", False, action, fenced=False, candidate=True)
