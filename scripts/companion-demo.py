#!/usr/bin/env python3
"""Loopback-only deterministic model and private ev companion verification.

No external dependencies, real provider credentials, or fabricated tool outcomes.
Run with --help for fixture options. Requests and replies are retained.
"""
import argparse
import hashlib
import http.client
import http.server
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import threading
import time
import uuid

MILESTONES = [
    ("Scope recorded", "Define a fixture-only checkout latency investigation; no production service is contacted."),
    ("Baseline supplied", "User-supplied synthetic baseline: checkout p95 840 ms across 100 fixture requests."),
    ("Bottleneck isolated", "User-supplied synthetic trace: repeated inventory reads account for 510 ms."),
    ("Change proposed", "Propose request-local inventory memoization; implementation is outside this demo."),
    ("Comparison supplied", "User-supplied synthetic comparison: p95 390 ms; no live benchmark was executed."),
    ("Handoff prepared", "Record limitations and request independent production validation before rollout."),
]


def encoded(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def content(message):
    value = message.get("content", "")
    if isinstance(value, list):
        return "\n".join(p.get("text", "") for p in value if isinstance(p, dict))
    return value or ""


def model_reply(request):
    messages = request.get("messages", [])
    latest = next((content(m) for m in reversed(messages) if m.get("role") == "user"), "")
    system = "\n".join(content(m) for m in messages if m.get("role") == "system")
    # Ordinary working-agent replies never claim to have run tools.
    if request.get("tools"):
        marks = re.findall(r"DEMO_STEP_(\d)", latest)
        index = int(marks[-1]) - 1 if marks else 0
        title, detail = MILESTONES[index]
        return f"**{title}.** {detail}\n\nThis is a deterministic model fixture, not a real investigation or executed benchmark."
    try:
        batch = json.loads(latest)
    except json.JSONDecodeError:
        batch = {}
    sources = batch.get("sources", []) if isinstance(batch, dict) else []
    operations = []
    for source in sources:
        marks = re.findall(r"DEMO_STEP_(\d)", encoded(source))
        if marks:
            title, detail = MILESTONES[int(marks[-1]) - 1]
            operations.append({"seq": source["seq"], "title": title, "detail": detail})
    # At most one milestone per marked source step in the current batch.
    operations = list({o["title"]: o for o in operations}.values())[:8]
    label = {"title": "Checkout latency · fixture demo", "description": "Understand checkout latency and outline a safe validation plan. Synthetic demo only.",
             "summary": "Identified repeated inventory reads in supplied traces and proposed request-local memoization. Results are synthetic; production validation is pending.",
             "state": "waiting", "next": "Independently validate the proposal before any rollout."}
    if '"add"' in system:
        return encoded(dict(label, add=operations, amend=[]))
    if sources or '"milestones"' in system or '"label"' in system:
        return encoded({"label": label, "milestones": operations})
    return encoded(label)  # legacy label mode is useful for diagnosing old binaries


class Fixture(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def do_POST(self):
        if self.path != "/v1/chat/completions":
            self.send_error(404)
            return
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        reply = model_reply(request)
        with self.server.record_lock:
            record = {"at": time.time(), "request": request, "reply": reply}
            with self.server.records.open("a") as output:
                output.write(encoded(record) + "\n")
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        def send(value):
            self.wfile.write(("data: " + encoded(value) + "\n\n").encode())
            self.wfile.flush()
        for start in range(0, len(reply), 96):
            send({"id": "demo", "choices": [{"index": 0, "delta": {"content": reply[start:start + 96]}}]})
        send({"id": "demo", "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
              "usage": {"prompt_tokens": 100, "completion_tokens": 50, "total_tokens": 150}})
        self.wfile.write(b"data: [DONE]\n\n")
        self.close_connection = True


def api(state, method, path, payload=None):
    class UnixConnection(http.client.HTTPConnection):
        def connect(self):
            import socket
            self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            self.sock.settimeout(120)
            self.sock.connect(str(state / "ev.sock"))
    connection = UnixConnection("localhost", timeout=120)
    connection.request(method, path, None if payload is None else encoded(payload),
                       {"Content-Type": "application/json", "X-Ev-Client": "companion-demo"})
    response = connection.getresponse()
    body = response.read()
    connection.close()
    if response.status >= 300:
        raise RuntimeError(f"{method} {path}: {response.status} {body.decode()}")
    return json.loads(body) if body.strip() else None


def records(path):
    return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []


def journal(path):
    return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []


def wait_for(check, description):
    deadline = time.monotonic() + 120
    while time.monotonic() < deadline:
        try:
            result = check()
            if result:
                return result
        except (OSError, ValueError):
            pass
        time.sleep(.2)
    raise RuntimeError("timed out: " + description)


def verify(args, server):
    root = args.directory.resolve()
    state, home = root / "state", root / "home"
    for directory in (
        state,
        home,
        root / "codex",
        root / "workspace",
        root / "user-home",
    ):
        directory.mkdir(mode=0o700)
    url = f"http://127.0.0.1:{server.server_port}/v1"
    assignment = {
        "connection": "fixture",
        "model": "companion-demo",
        "enabled": True,
        "budget": 200,
    }
    files = {
        "settings.json": {"tailscale": False, "memory": False},
        "providers.json": {
            "connections": [
                {
                    "id": "fixture",
                    "name": "Fixture",
                    "adapter": "chat",
                    "base_url": url,
                    "models": ["companion-demo"],
                }
            ],
            "defaults": {"work": assignment, "background": assignment},
        },
        "provider-fixture-auth.json": {
            "source": "key",
            "adapter": "chat",
            "destination": url,
            "key": "fixture-not-a-secret",
        },
    }
    for name, value in files.items():
        path = home / name
        path.write_text(encoded(value))
        path.chmod(0o600)
    # whitelist environment and isolate login stores as well as ev configuration.
    env = {k: os.environ[k] for k in ("PATH", "TMPDIR") if k in os.environ}
    env.update(
        HOME=str(root / "user-home"),
        EV_STATE=str(state),
        EV_HOME=str(home),
        CODEX_HOME=str(root / "codex"),
        EV_MEMORY="off",
    )
    (root / "view-env.sh").write_text(
        "\n".join(
            f"export {k}={__import__('shlex').quote(v)}"
            for k, v in env.items()
            if k.startswith("EV_") or k in ("HOME", "CODEX_HOME")
        )
        + "\n"
    )
    processes = []
    log = (root / "server.log").open("a")

    def start():
        process = subprocess.Popen(
            [str(args.ev.resolve()), "serve", "--tailscale=false"],
            cwd=root / "workspace",
            env=env,
            stdout=log,
            stderr=log,
        )
        processes.append(process)
        wait_for(lambda: api(state, "GET", "/v1/info"), "private server ready")
        return process

    def stop(process):
        process.send_signal(signal.SIGTERM)
        process.wait(timeout=20)

    try:
        process = start()
        sid = uuid.uuid4().hex
        (root / "session-id").write_text(sid + "\n")
        api(state, "POST", "/v1/sessions", {"id": sid, "cwd": str(root / "workspace"), "provider": "fixture", "model": "companion-demo"})
        path = state / "sessions" / (sid + ".jsonl")
        labels = []
        for index, (title, detail) in enumerate(MILESTONES, 1):
            api(state, "POST", f"/v1/sessions/{sid}/inputs", {"id": uuid.uuid4().hex, "mode": "queue", "text": f"DEMO_STEP_{index}: {title}. {detail} This is supplied synthetic demo evidence. Acknowledge without using tools."})
            wait_for(lambda: sum(e.get("type") == "turn.end" for e in journal(path)) >= index, "turn completion")
            labels.append(api(state, "POST", f"/v1/sessions/{sid}/label", {}))
            time.sleep(args.spacing)
        observations = [e for e in journal(path) if e.get("type") == "observation"]
        assert observations, "no persisted observation: binary may still use legacy labels"
        companion_id = hashlib.sha256(b"ev companion\x00" + sid.encode()).hexdigest()[:32]
        companion_path = state / "sessions" / "companions" / (companion_id + ".jsonl")
        exchanges = [e for e in journal(companion_path) if e.get("type") == "companion.exchange"]
        assert exchanges, "no separate durable companion exchanges"
        calls = [r for r in records(server.records) if not r["request"].get("tools")]
        assert len(calls) >= 2, "need multiple companion requests"
        previous = None
        cursor = 0
        for record in calls:
            messages = record["request"]["messages"]
            assert not record["request"].get("tools"), "companion has tools"
            if previous:
                assert messages[:len(previous)] == previous, "unstable incremental request prefix"
            previous = messages
            batch = json.loads(content(messages[-1]))
            sources = batch["sources"]
            assert sources and min(s["seq"] for s in sources) > cursor, "repeated source batch"
            cursor = max(s["seq"] for s in sources)
        assert len(labels[-1].get("timeline", [])) >= 6, "need six grounded milestones for screenshots"
        before = len(records(server.records))
        api(state, "POST", f"/v1/sessions/{sid}/label", {})
        assert len(records(server.records)) == before, "unchanged refresh called model"
        stop(process)
        process = start()
        recovered = api(state, "POST", f"/v1/sessions/{sid}/label", {})
        assert recovered == labels[-1], "restart changed projection"
        assert len(records(server.records)) == before, "restart inferred on unchanged source"
        (root / "evidence.json").write_text(json.dumps({"session": sid, "companion": companion_id, "labels": labels,
            "companion_requests": len(calls), "restart": "passed", "unchanged_refresh": "zero calls", "synthetic": True}, indent=2))
        print(f"PASS: evidence in {root}; root {sid}", flush=True)
        if args.hold:
            print("Private server and fixture remain live; Ctrl-C after native screenshots.", flush=True)
            while True:
                time.sleep(1)
    finally:
        for process in processes:
            if process.poll() is None:
                stop(process)
        log.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--directory", type=Path, required=True, help="new private evidence directory (must not exist)")
    parser.add_argument("--ev", type=Path, help="already installed scratch binary; omit for fixture-only mode")
    parser.add_argument("--port", type=int, default=0)
    parser.add_argument("--spacing", type=float, default=2, help="real seconds between recorded turns")
    parser.add_argument("--hold", action="store_true")
    args = parser.parse_args()
    args.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", args.port), Fixture)
    server.records = args.directory / "requests.jsonl"
    server.record_lock = threading.Lock()
    print(f"Fixture: http://127.0.0.1:{server.server_port}/v1", flush=True)
    try:
        if args.ev:
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            try:
                verify(args, server)
            finally:
                server.shutdown()
        else:
            server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()


if __name__ == "__main__":
    main()
