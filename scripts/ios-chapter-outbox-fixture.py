#!/usr/bin/env python3
"""Loopback-only fixture for EvMobileUITests/ChapterOutboxTests.

Start one fresh process per test run. Use its printed URL as the value of
TEST_RUNNER_EV_CHAPTER_FIXTURE for xcodebuild test on an iOS simulator.
The first send attempt to A closes A and loses the
command response; the receipt route remains unavailable. B accepts no send.
"""

import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit


OLD = "a" * 32
NEW = "b" * 32
SESSIONS = "/v1/sessions"
LIVE = {"type": "live", "live": {"text": "", "controller": ""}}
POSTS = []
CLOSED = threading.Event()
LOCK = threading.Lock()


def chapter(id):
    old = id == OLD
    title = "Chapter A" if old else "Chapter B"
    assistant = {"title": title}
    if not old:
        assistant["previous"] = OLD
    return {
        "id": id,
        "incarnation": id,
        "status": "closed" if old and CLOSED.is_set() else "idle",
        "assistant": assistant,
    }


class Fixture(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def setup(self):
        super().setup()
        self.connection.settimeout(20)

    def read_json(self):
        if self.headers.get("Transfer-Encoding", "").lower() == "chunked":
            data = bytearray()
            while size := int(self.rfile.readline().strip(), 16):
                data.extend(self.rfile.read(size))
                self.rfile.read(2)
            self.rfile.read(2)
        else:
            data = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        return json.loads(data or b"{}")

    def reply(self, value, status=200):
        data = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def missing(self):
        self.reply({"code": "not_found", "message": "Unavailable in fixture"}, 404)

    def do_GET(self):
        path = urlsplit(self.path)
        if path.path == "/v1/info":
            self.reply({
                "api": 9,
                "name": "chapter-fixture",
                "capabilities": ["assistant-v1", "session-inputs-v3"],
            })
        elif path.path == SESSIONS:
            self.reply([chapter(NEW), chapter(OLD)] if CLOSED.is_set() else [chapter(OLD)])
        elif path.path in (f"{SESSIONS}/{OLD}", f"{SESSIONS}/{NEW}"):
            self.reply(chapter(path.path.split("/")[-1]))
        elif path.path in (f"{SESSIONS}/{OLD}/events", f"{SESSIONS}/{NEW}/events"):
            self.events(path.path.split("/")[-2], int(parse_qs(path.query).get("after", ["0"])[0]))
        elif path.path == "/v1/projects":
            self.reply([])
        elif path.path == "/v1/models":
            self.reply({})
        elif path.path == "/fixture/posts":
            with LOCK:
                posts = POSTS[:]
            self.reply(posts)
        else:
            self.missing()

    def events(self, id, after):
        self.send_response(200)
        self.send_header("Content-Type", "application/x-ndjson")
        self.send_header("Transfer-Encoding", "chunked")
        self.send_header("X-Ev-Lineage", id)
        self.end_headers()

        def write(event):
            data = (json.dumps(event) + "\n").encode()
            self.wfile.write(f"{len(data):x}\r\n".encode() + data + b"\r\n")

        closed = id == OLD and CLOSED.is_set()
        try:
            if after < 1:
                write({"seq": 1, "type": "session", "session": {"id": id, "incarnation": id}})
            if closed and after < 2:
                write({"seq": 2, "type": "close"})
            write(LIVE)
            if id == OLD and not closed and CLOSED.wait(30):
                write({"seq": 2, "type": "close"})
            # An open stream, not EOF after replay. B never waits on A.
            keepalive = threading.Event()
            while not keepalive.wait(2):
                write({"type": "ping"})
        except (ConnectionError, TimeoutError):
            return

    def do_PUT(self):
        self.read_json()
        if self.path == "/v1/assistant":
            self.reply(chapter(NEW if CLOSED.is_set() else OLD))
        else:
            self.missing()

    def do_POST(self):
        body = self.read_json()
        if not self.path.endswith("/commands") or body.get("type") not in (
            "input.submit", "input.submit_plan"
        ):
            self.missing()
            return
        id = body.get("id") or body["input"]["id"]
        with LOCK:
            POSTS.append([self.path, id])
            print(f"submit {self.path} {id}", flush=True)
            if len(POSTS) != 1 or self.path != f"{SESSIONS}/{OLD}/commands":
                self.missing()
                return
        self.close_connection = True
        CLOSED.set()


if __name__ == "__main__":
    with ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
        print(f"http://127.0.0.1:{server.server_port}", flush=True)
        server.serve_forever()
