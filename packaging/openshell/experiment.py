#!/usr/bin/env python3
"""Opt-in, credential-free compatibility experiment on a disposable sandbox."""

import argparse
import json
import os
import re
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.request
import uuid
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path


def run(args, **kwargs):
    return subprocess.run(
        args, check=True, text=True, capture_output=True, timeout=60, **kwargs
    )


def wait_for(action):
    deadline = time.monotonic() + 30
    while True:
        try:
            return action()
        except (OSError, subprocess.SubprocessError, AssertionError):
            if time.monotonic() >= deadline:
                raise
            time.sleep(0.2)


class Experiment:
    def __init__(self, args, evidence):
        self.args = args
        self.evidence = evidence
        self.name = "ev-p-" + uuid.uuid4().hex[:8]
        self.image = self.name + ":local"
        self.url = f"http://127.0.0.1:{args.port}"
        self.token = ""
        self.forward = None
        self.forward_log = None
        self.created = []
        self.provider_created = False
        self.env = dict(
            os.environ, EV_HOME=str(evidence / "home"), EV_STATE=str(evidence / "state")
        )

    def oshell(self, *args, **kwargs):
        return run([self.args.openshell, *args], **kwargs)

    def execute(self, *args, **kwargs):
        return self.oshell(
            "sandbox",
            "exec",
            self.name,
            "--no-tty",
            "--no-login-shell",
            "--",
            *args,
            **kwargs,
        )

    def request(self, path, token=None):
        headers = {"X-Ev-Client": "openshell-experiment"}
        if token is None:
            token = self.token
        if token:
            headers["Authorization"] = "Bearer " + token
        return urllib.request.urlopen(
            urllib.request.Request(self.url + path, headers=headers), timeout=5
        )

    def build_fixture(self):
        context = self.evidence / "image"
        context.mkdir()
        env = dict(os.environ, CGO_ENABLED="0", GOOS="linux", GOARCH=self.args.arch)
        run(
            [
                "go",
                "build",
                "-o",
                str(context / "fixture"),
                "./packaging/openshell/fixture",
            ],
            env=env,
        )
        (context / "Dockerfile").write_text(
            f"FROM {self.args.image}\nCOPY --chmod=0755 fixture /usr/local/bin/fixture\n"
        )
        result = run(
            [
                "docker",
                "build",
                "--platform",
                "linux/" + self.args.arch,
                "-t",
                self.image,
                str(context),
            ]
        )
        (self.evidence / "build.log").write_text(result.stdout + result.stderr)

    def check_gate(self):
        name = self.name + "-gate"
        self.created.append(name)
        result = subprocess.run(
            [
                self.args.openshell,
                "sandbox",
                "create",
                "--name",
                name,
                "--from",
                self.args.image,
                "--policy",
                "packaging/openshell/policy.yaml",
                "--no-auto-providers",
                "--no-tty",
                "--",
                "/usr/local/bin/ev-openshell-start",
            ],
            text=True,
            capture_output=True,
            check=False,
            timeout=30,
        )
        (self.evidence / "gate.log").write_text(result.stdout + result.stderr)
        # This characterization expects rejection on the pinned runtime.
        if result.returncode != 2 or "incompatible sandbox" not in result.stderr:
            raise RuntimeError(
                "expected the v0.1.5 startup rejection; inspect gate.log"
            )
        print("PASS: guarded startup rejected the incompatible runtime", flush=True)

    def create(self):
        self.created.append(self.name)
        envs = [
            "EV_STATE=/sandbox/state",
            "EV_HOME=/sandbox/config",
            "EV_PROVIDER=openrouter",
            "EV_ROUTINES=off",
            "EV_MEMORY=off",
            "EV_OPENROUTER_URL=http://127.0.0.1:18991/v1",
            "OPENROUTER_API_KEY=fixture-not-a-secret",
        ]
        flags = [item for env in envs for item in ("--env", env)]
        # Deliberately run the bounded fixture without the production gate to
        # reproduce the incompatibility. No real model, credentials, or repository.
        self.oshell(
            "sandbox",
            "create",
            "--name",
            self.name,
            "--from",
            self.image,
            "--policy",
            "packaging/openshell/policy.yaml",
            "--no-auto-providers",
            "--restart-policy",
            "always",
            *flags,
            "--detach",
            "--",
            "sh",
            "-c",
            "mkdir -p /sandbox/repo; /usr/local/bin/fixture >/sandbox/fixture.log 2>&1 & "
            "exec ev serve --tailscale=false --listen 127.0.0.1:7448",
        )
        self.token = wait_for(
            lambda: self.execute("cat", "/sandbox/state/server-token").stdout.strip()
        )
        self.start_forward()
        run(
            [
                self.args.ev,
                "remote",
                "add",
                "probe",
                "--url",
                self.url,
                "--token-stdin",
            ],
            input=self.token + "\n",
            env=self.env,
        )

    def start_forward(self):
        self.stop_forward()
        self.forward_log = (self.evidence / "forward.log").open("a")
        self.forward = subprocess.Popen(
            [
                self.args.openshell,
                "forward",
                "service",
                self.name,
                "--target-port",
                "7448",
                "--local",
                f"127.0.0.1:{self.args.port}",
            ],
            stdout=self.forward_log,
            stderr=subprocess.STDOUT,
        )
        wait_for(self.info)

    def stop_forward(self):
        if self.forward is not None:
            self.forward.terminate()
            self.forward.wait(timeout=10)
            self.forward = None
        if self.forward_log is not None:
            self.forward_log.close()
            self.forward_log = None

    def info(self):
        with self.request("/v1/info") as response:
            return json.load(response)

    def unauthorized(self):
        for token in ("", "wrong"):
            try:
                with self.request("/v1/info", token):
                    raise AssertionError("unauthenticated access succeeded")
            except urllib.error.HTTPError as error:
                assert error.code == 401, error.code
        print("PASS: absent and wrong bearer tokens rejected", flush=True)

    def turn(self):
        result = run(
            [
                self.args.ev,
                "ask",
                "--remote",
                "probe",
                "--cwd",
                "/sandbox/repo",
                "--provider",
                "openrouter",
                "--model",
                "z-ai/glm-5.3-flash",
                "--permissions",
                "full-access",
                "Exercise the fixture.",
            ],
            env=self.env,
        )
        (self.evidence / "turn.log").write_text(result.stdout + result.stderr)
        assert "OPENSHELL_SMOKE_OK" in result.stdout, result.stdout
        session = re.search(r"ev: session ([a-f0-9]+)", result.stderr).group(1)
        return session

    def events(self, session, after=0):
        events = []
        with self.request(f"/v1/sessions/{session}/events?after={after}") as response:
            for line in response:
                event = json.loads(line)
                if event["type"] == "live":
                    return events
                if event.get("seq", 0):
                    events.append(event)
        raise AssertionError("stream ended before live marker")

    def replay(self, session, before):
        self.start_forward()
        assert self.events(session) == before, "reconnected stream changed history"
        after = before[len(before) // 2]["seq"]
        assert self.events(session, after) == [e for e in before if e["seq"] > after]
        old = json.loads(self.oshell("sandbox", "get", self.name, "-o", "json").stdout)
        try:
            self.execute("ev", "stop")
        except subprocess.CalledProcessError:
            # The supervisor can close exec's relay before delivering its exit.
            pass
        wait_for(lambda: self.restarted(old["main_process_instance_id"]))
        self.start_forward()
        assert self.events(session) == before, "ev restart changed durable history"
        assert self.execute("cat", "/sandbox/repo/probe.txt").stdout == "after\n"
        print(
            "PASS: reconnect, sequence replay, and supervised ev restart preserved state",
            flush=True,
        )

    def restarted(self, old_id):
        current = json.loads(
            self.oshell("sandbox", "get", self.name, "-o", "json").stdout
        )
        assert (
            current["phase"] == "Ready"
            and current["main_process_instance_id"] != old_id
        )
        return current

    def credentials(self):
        secret = uuid.uuid4().hex
        requests = []

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                valid = self.headers.get("Authorization") == "Bearer " + secret
                requests.append((self.path, valid))
                self.send_response(200 if valid else 401)
                self.end_headers()
                self.wfile.write(b"SUBSTITUTED" if valid else b"REJECTED")

            def log_message(self, *_args):
                pass

        server = HTTPServer(("127.0.0.1", 0), Handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            self.credential_requests(server.server_port, secret)
            assert requests == [("/probe", True)], requests
        finally:
            server.shutdown()
            thread.join()
            server.server_close()
        print(
            "PASS: credential substitution, path restriction, and binary restriction",
            flush=True,
        )

    def credential_requests(self, port, secret):
        profile = self.evidence / "credential-profile.yaml"
        profile.write_text(f"""id: {self.name}
display_name: Synthetic ev experiment
credentials:
  - name: api_key
    env_vars: [EV_FIXTURE_KEY]
    required: true
    auth_style: bearer
    header_name: authorization
endpoints:
  - host: host.openshell.internal
    port: {port}
    protocol: rest
    enforcement: enforce
    rules:
      - allow: {{method: GET, path: /probe}}
binaries: [/usr/bin/curl]
""")
        self.oshell("profile", "import", "-f", str(profile))
        self.provider_created = True
        self.oshell(
            "provider",
            "create",
            "--name",
            self.name,
            "--type",
            self.name,
            "--credential",
            "EV_FIXTURE_KEY",
            env=dict(os.environ, EV_FIXTURE_KEY=secret),
        )
        self.oshell("sandbox", "provider", "attach", self.name, self.name, "--wait")
        placeholder = self.execute("printenv", "EV_FIXTURE_KEY").stdout.strip()
        assert placeholder and placeholder != secret
        command = (
            'curl -fsS --max-time 5 -H "Authorization: Bearer $EV_FIXTURE_KEY" '
            f"http://host.openshell.internal:{port}/probe"
        )
        assert self.execute("sh", "-c", command).stdout == "SUBSTITUTED"
        self.execute("cp", "/usr/bin/curl", "/sandbox/copied-curl")
        for denied in (
            command.replace("/probe", "/blocked"),
            command.replace("curl -", "/sandbox/copied-curl -"),
        ):
            try:
                self.execute("sh", "-c", denied)
            except subprocess.CalledProcessError:
                continue
            raise AssertionError("policy admitted a forbidden request")

    def verify(self):
        self.build_fixture()
        self.check_gate()
        self.create()
        self.unauthorized()
        session = self.turn()
        events = self.events(session)
        (self.evidence / "events.json").write_text(json.dumps(events, indent=2) + "\n")
        results = [
            e["message"] for e in events if e.get("message", {}).get("role") == "tool"
        ]
        assert len(results) == 9, len(results)
        stop = next(m for m in results if m["tool_call_id"] == "probe_7")
        print(
            "PASS: native file tools, denied IO, shell run/poll, and egress probes",
            flush=True,
        )
        self.replay(session, events)
        self.credentials()
        duration = stop["run"]["duration_ms"]
        exit_code = stop["facts"]["shell"]["exit_code"]
        assert duration >= 2000 and exit_code == 0, (
            "expected the v0.1.5 cancellation failure"
        )
        print(
            f"CONFIRMED BLOCKER: force-stop took {duration} ms; job exited naturally ({exit_code})",
            flush=True,
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--openshell", default="openshell")
    parser.add_argument("--ev", default="/tmp/ev-check/bin/ev")
    parser.add_argument("--image", default="ev-openshell:local")
    parser.add_argument("--arch", default=run(["go", "env", "GOARCH"]).stdout.strip())
    parser.add_argument("--port", type=int, default=17449)
    args = parser.parse_args()
    os.chdir(Path(__file__).resolve().parents[2])
    evidence = Path(tempfile.mkdtemp(prefix="ev-os-", dir="/tmp"))
    experiment = Experiment(args, evidence)
    print(f"Private evidence: {evidence}", flush=True)
    try:
        experiment.verify()
    finally:
        experiment.stop_forward()
        print(
            "Retained disposable resources; remove after inspecting evidence:",
            flush=True,
        )
        for name in experiment.created:
            print(f"  openshell sandbox delete {name}", flush=True)
        if experiment.provider_created:
            print(f"  openshell provider delete {experiment.name}", flush=True)
            print(f"  openshell profile delete {experiment.name}", flush=True)
        print(f"  docker image rm {experiment.image}", flush=True)


if __name__ == "__main__":
    main()
