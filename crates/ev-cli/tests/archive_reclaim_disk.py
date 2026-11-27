"""Run against disposable state only.

Usage: archive_reclaim_disk.py EV_93E16310D CANDIDATE [EV_217DD118B]
The first executable is the post-format attachment baseline (409 fence).
The optional third executable checks the pre-format writer refusal (400).
Pass all three to exercise both historical writer matrices.
"""

import base64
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

    def request(
        method, path, body=None, first_record=False, headers=False, client=True
    ):
        with contextlib.closing(Connection("localhost", timeout=10)) as conn:
            conn.request(
                method,
                path,
                body,
                {"Content-Type": "application/json"}
                | ({"X-Ev-Client": "fixture"} if client else {}),
            )
            reply = conn.getresponse()
            result = reply.status, reply.readline() if first_record else reply.read()
            return (*result, reply.headers) if headers else result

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


GIF = base64.b64decode("R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7")
DIGEST = hashlib.sha256(GIF).hexdigest()


def case(
    binary,
    phase,
    torn,
    action,
    fenced,
    reader=None,
    candidate=False,
    held=False,
    pre_format=False,
):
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

        (files[1].parent / DIGEST).write_bytes(GIF)
        blob_route = route + "/blobs/" + DIGEST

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
            if action == "blob":
                status, body, headers = request("GET", blob_route, headers=True)
                if candidate:
                    assert (status, body) == (200, GIF), (status, body)
                    assert headers["Content-Type"] == "image/gif"
                    assert (
                        headers["Cache-Control"]
                        == "private, max-age=31536000, immutable"
                    )
                    assert request("GET", route + "/blobs/" + "0" * 64)[0] == 404
                else:
                    assert status != 200 and b"reclamation is disabled" in body, (
                        status,
                        body,
                    )
                assert snapshot() == before
            elif action == "claim":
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
            if action == "blob":
                pass
            elif fenced:
                expected = (
                    (400, b"invalid payload")
                    if pre_format
                    else (409, b"reclamation is disabled")
                )
                assert status == expected[0] and expected[1] in body, (status, body)
                assert snapshot() == before
            else:
                assert 200 <= status < 300, (status, body)
                assert journal.exists() == (action != "delete")
        if action == "blob" and candidate and not torn:
            append(
                "close", {"archive": {"expected_turn": "", "keep_workspace": choice}}
            )
            journal.write_bytes(data + json.dumps(lines[-1]).encode() + b"\n")
            illegal = snapshot()
            with server(binary, root) as request:
                status, body = request("GET", blob_route)
                assert (
                    status != 200
                    and b"archive reclaim receipt cannot be replaced" in body
                ), (status, body)
            assert snapshot() == illegal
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


def legacy_blob_controls(binary):
    sid = "a" * 32
    route = "/v1/sessions/" + sid
    blob = route + "/blobs/" + DIGEST
    with tempfile.TemporaryDirectory(prefix="ev-blob-legacy-") as directory:
        root = Path(directory)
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
            assert status == 200, body
            journals = root / "state/sessions"
            journal = journals / (sid + ".jsonl")
            blobs = journals / (sid + ".blobs")
            blobs.mkdir(exist_ok=True)
            (blobs / DIGEST).write_bytes(GIF)
            assert request("GET", blob) == (200, GIF)
            assert request("PUT", route + "/archive")[0] == 200
        intact = journal.read_bytes()
        journal.write_bytes(intact + b'{"type":')
        with server(binary, root) as request:
            assert request("GET", blob) == (200, GIF)
            assert journal.read_bytes() == intact
        with server(binary, root) as request:
            assert request("GET", blob) == (200, GIF)
            attachment = blobs / DIGEST
            denied = request("GET", blob, client=False)
            invalid = [
                request("GET", path)
                for path in (
                    "/v1/sessions/invalid/blobs/" + DIGEST,
                    route + "/blobs/not-a-digest",
                    route + "/blobs/%2e%2e%2f" + DIGEST,
                )
            ]
            assert denied[0] >= 400 and all(status >= 400 for status, _ in invalid)
            attachment.write_bytes(b"wrong digest")
            corrupt = request("GET", blob)
            with attachment.open("wb") as file:
                file.truncate((16 << 20) + 1)
            oversized = request("GET", blob)
            attachment.unlink()
            missing = request("GET", blob)
            target = root / "other.gif"
            target.write_bytes(GIF)
            attachment.symlink_to(target)
            unsafe = request("GET", blob)
            assert missing[0] == 404
            assert all(status >= 400 for status, _ in (corrupt, oversized, unsafe))
            attachment.unlink()
            attachment.write_bytes(GIF)
        records = [json.loads(line) for line in intact.splitlines()]
        header = records[0]
        variants = []
        record = {**header, "session": {**header["session"], "id": "b" * 32}}
        variants.append(json.dumps(record).encode() + b"\n")
        companion = hashlib.sha256(b"ev companion\0" + sid.encode()).hexdigest()[:32]
        record = {
            **header,
            "session": {"id": companion, "cwd": "", "companion": {"root": sid}},
        }
        (journals / (companion + ".jsonl")).write_bytes(
            json.dumps(record).encode() + b"\n"
        )
        with server(binary, root) as request:
            companion_reply = request("GET", f"/v1/sessions/{companion}/blobs/{DIGEST}")
        assert companion_reply[0] == 404, companion_reply
        delete = {
            "seq": records[-1]["seq"] + 1,
            "time": records[-1]["time"],
            "type": "delete",
            "delete": {},
        }
        variants.append(intact + json.dumps(delete).encode() + b"\n")
        legacy_errors = []
        for data in variants:
            journal.write_bytes(data)
            with server(binary, root) as request:
                legacy_errors.append(request("GET", blob))
            assert journal.read_bytes() == data
        assert b"journal session id does not match its filename" in legacy_errors[0][1]
        assert json.loads(legacy_errors[1][1])["code"] == "closed", legacy_errors[1]
        legacy_errors.append(companion_reply)
        journal.write_bytes(b"")
        with server(binary, root) as request:
            empty = request("GET", blob)
            assert empty[0] == 404 and not journal.exists(), empty
            orphan = request("GET", blob)
            assert orphan == empty, (orphan, empty)
        assert (blobs / DIGEST).read_bytes() == GIF
        return (
            empty,
            orphan,
            denied,
            invalid,
            corrupt,
            oversized,
            missing,
            unsafe,
            legacy_errors,
        )


if __name__ == "__main__":
    baseline = str(Path(sys.argv[1]).resolve(strict=True))
    reader = str(Path(sys.argv[2]).resolve(strict=True))
    pre_format = (
        str(Path(sys.argv[3]).resolve(strict=True)) if len(sys.argv) == 4 else None
    )
    case(baseline, "armed", True, "blob", fenced=True, held=True)
    assert legacy_blob_controls(baseline) == legacy_blob_controls(reader)
    for phase, torn, held in itertools.product(
        ("armed", "retired", "reclaimed"), (False, True), (False, True)
    ):
        case(reader, phase, torn, "blob", fenced=True, candidate=True, held=held)
    for phase, torn, action in itertools.product(
        ("armed", "retired", "reclaimed"),
        (False, True),
        ("archive", "delete", "confirm"),
    ):
        if action != "confirm":
            case(baseline, phase, torn, action, fenced=True, reader=reader)
            if pre_format:
                case(
                    pre_format,
                    phase,
                    torn,
                    action,
                    fenced=True,
                    reader=reader,
                    pre_format=True,
                )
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
