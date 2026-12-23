#!/usr/bin/env python3
"""Loopback-only fixture for EvMobileUITests/ChapterOutboxTests.

Start one fresh process per test run. Use its printed URL as the value of
TEST_RUNNER_EV_CHAPTER_FIXTURE for xcodebuild test on an iOS simulator.
The first send attempt to A loses its command response. By default A
closes immediately and the receipt remains unavailable. With --late-settlement,
the test controls when A closes and the replay exposes the original input.
With --plan-comment, the server explicitly refuses a comment as A closes.
With --refuse, it explicitly refuses an ordinary message as A closes.
With --catalogue-lag, B is absent from the catalogue, and a second lookup
of the current chapter after B was returned fails.
With --held-successor-replay, B closes after discovery, and C is returned
while B's answer is still held behind the replay boundary.
B accepts no send in any scenario.
"""

import argparse
import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit


OLD = "a" * 32
NEW = "b" * 32
THIRD = "c" * 32
SESSIONS = "/v1/sessions"
LIVE = {"type": "live", "live": {"text": "", "controller": ""}}
POSTS = []
CLOSED = threading.Event()
SETTLED = threading.Event()
LOCK = threading.Lock()
LATE = False
PLAN_COMMENT = False
REFUSE = False
CATALOGUE_LAG = False
HELD_REPLAY = False
SCHEDULES = False
SCHEDULE_RETRY = False
SCHEDULE_READS = 0
SCHEDULE_WRITES = []
DIRECT_OPEN = False
TITLE_EDGES = False
SCHEDULED_RUN = False
HELD_ASSISTANT = False
ASSISTANT_RELEASED = threading.Event()
SCHEDULE_CHANGED = threading.Event()
SUCCESSOR_CLOSED = threading.Event()
SUCCESSOR_RELEASED = threading.Event()
SUCCESSOR_LOOKUPS = 0
INPUT_TEXT = "keep this on chapter A"


def chapter(id):
    old = id == OLD
    title = "Chapter A" if old else "Chapter B" if id == NEW else "Chapter C"
    assistant = {"title": "Review the next release" if TITLE_EDGES else title}
    if not old:
        assistant["previous"] = OLD if id == NEW else NEW
    return {
        "id": id,
        "incarnation": id,
        "status": "closed" if (old and CLOSED.is_set()) or (id == NEW and SUCCESSOR_CLOSED.is_set()) else "idle",
        "assistant": assistant,
        "cwd": "/private/fixture/assistant-workspace",
        "permissions": "full-access",
        "model": "gpt-6.2-sol" if TITLE_EDGES else "",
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
        global SCHEDULE_READS
        path = urlsplit(self.path)
        if path.path == "/v1/info":
            self.reply({
                "api": 9,
                "name": "chapter-fixture",
                "capabilities": ["assistant-v1", "session-inputs-v3"],
            })
        elif path.path == SESSIONS and DIRECT_OPEN:
            self.reply([chapter(NEW)])
        elif path.path == SESSIONS:
            self.reply([chapter(NEW), chapter(OLD)] if CLOSED.is_set() and not CATALOGUE_LAG else [chapter(OLD)])
        elif path.path in (f"{SESSIONS}/{OLD}", f"{SESSIONS}/{NEW}", f"{SESSIONS}/{THIRD}"):
            self.reply(chapter(path.path.split("/")[-1]))
        elif path.path in (f"{SESSIONS}/{OLD}/events", f"{SESSIONS}/{NEW}/events", f"{SESSIONS}/{THIRD}/events"):
            self.events(path.path.split("/")[-2], int(parse_qs(path.query).get("after", ["0"])[0]))
        elif PLAN_COMMENT and path.path == f"{SESSIONS}/{OLD}/file":
            self.reply({"path": f".ev.local/plans/{OLD}.md", "version": "fixture-plan", "content": "Verify the rollback."})
        elif path.path == "/v1/projects":
            self.reply([])
        elif path.path == "/v1/models":
            self.reply({})
        elif (SCHEDULES or SCHEDULE_RETRY) and path.path == "/v1/schedules":
            with LOCK:
                SCHEDULE_READS += 1
                reads = SCHEDULE_READS
            if SCHEDULE_RETRY and reads <= 2:
                self.reply({"code": "unavailable", "error": "fixture transient read"}, 503)
                return
            changed = SCHEDULE_CHANGED.is_set()
            self.reply({"schedules": [{
                "id": OLD, "state": "paused" if changed else "active",
                "instruction": "Check the build", "session": OLD, "expires": 1900000000,
                "interval": {"interval": 600, "next_due": 1800000000,
                             "pending": None, "revision": 2 if changed else 1, "paused": changed},
                "bound": False, "budget": {"admitted": 0, "limit": 256},
                "next_run": None if changed else 1800000000, "put_off": None,
            }], "next_after": None})
        elif path.path == "/fixture/mode":
            self.reply("held-assistant" if HELD_ASSISTANT else "scheduled-run" if SCHEDULED_RUN else "title-edges" if TITLE_EDGES else "schedule-retry" if SCHEDULE_RETRY else "direct-open" if DIRECT_OPEN else "schedules" if SCHEDULES else "late" if LATE else "plan-comment" if PLAN_COMMENT else "refuse" if REFUSE else "catalogue-lag" if CATALOGUE_LAG else "held-replay" if HELD_REPLAY else "unconfirmed")
        elif path.path == "/fixture/schedule-writes":
            with LOCK:
                writes = SCHEDULE_WRITES[:]
            self.reply(writes)
        elif path.path == "/fixture/schedule-reads":
            with LOCK:
                reads = SCHEDULE_READS
            self.reply(reads)
        elif path.path == "/fixture/successor-lookups":
            with LOCK:
                lookups = SUCCESSOR_LOOKUPS
            self.reply(lookups)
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

        def journal():
            if DIRECT_OPEN:
                return [
                    {"seq": 2, "type": "message", "message": {"role": "assistant", "text": "An answer in chapter A"}},
                    {"seq": 3, "type": "close"},
                ]
            if not LATE:
                return [{"seq": 6 if PLAN_COMMENT else 2, "type": "close"}]
            # Status is learned from the server before the event stream
            # catches up. A settings record prompts the status refresh.
            records = [{"seq": 2, "type": "settings", "settings": {"model": "fixture"}}]
            if SETTLED.is_set():
                with LOCK:
                    original = POSTS[0][1]
                records.extend([
                    {"seq": 3, "type": "input", "input": {"id": original, "text": INPUT_TEXT, "mode": "queue"}},
                    {"seq": 4, "type": "close"},
                ])
            return records

        try:
            cursor = after

            def catch_up():
                nonlocal cursor
                if id == OLD and CLOSED.is_set():
                    for event in journal():
                        if event["seq"] > cursor:
                            write(event)
                            cursor = event["seq"]

            if cursor < 1:
                write({"seq": 1, "type": "session", "session": {"id": id, "incarnation": id}})
                cursor = 1
            if SCHEDULED_RUN and id == OLD and cursor < 3:
                text = "Check the release notes, review the build results, and summarize anything that still needs attention."
                if cursor < 2:
                    write({"seq": 2, "type": "input", "input": {
                        "id": THIRD, "mode": "queue", "from": "schedule", "text": text,
                    }})
                write({"seq": 3, "type": "message", "message": {
                    "role": "user", "input": THIRD, "from": "schedule", "text": text,
                }})
                cursor = 3
            if TITLE_EDGES and id == OLD:
                initial = [{"type": "question.async", "async_question": {
                    "kind": "posted", "id": "d" * 32, "turn": "fixture-turn", "call_id": "fixture-call",
                    "questions": [{"question": "Who should review the release?"}],
                }}]
                for n in range(32):
                    initial.append({"type": "message", "message": {
                        "role": "user" if n % 2 else "assistant",
                        "text": f"Release note {n + 1}: verify the transcript does not show through the bars.",
                    }})
                for seq, event in enumerate(initial, start=2):
                    if seq > cursor:
                        write(dict(event, seq=seq))
                        cursor = seq
            if PLAN_COMMENT and id == OLD:
                initial = [
                    {"seq": 2, "type": "planning", "planning": {"enabled": True}},
                    {"seq": 3, "type": "message", "message": {"role": "assistant", "text": "Review the proposed changes."}},
                    {"seq": 4, "type": "message", "message": {"role": "assistant", "text": "",
                        "tool_calls": [{"id": "present", "name": "present_plan", "arguments": {}}]}},
                    {"seq": 5, "type": "message", "message": {"role": "tool", "tool_call_id": "present",
                        "text": "Plan ready", "facts": {"proposal": {"version": "fixture-plan"}}}},
                ]
                for event in initial:
                    if event["seq"] > cursor:
                        write(event)
                        cursor = event["seq"]
            if HELD_REPLAY and id == NEW:
                if not SUCCESSOR_RELEASED.wait(20):
                    return
                if cursor < 2:
                    write({"seq": 2, "type": "message", "message": {"role": "assistant", "text": "B answer to read"}})
                    cursor = 2
                if cursor < 3:
                    write({"seq": 3, "type": "close"})
                    cursor = 3
            catch_up()
            write(LIVE)
            # An open stream, not EOF after replay. B never waits on A.
            keepalive = threading.Event()
            while not keepalive.wait(0.2):
                catch_up()
                write({"type": "ping"})
        except (ConnectionError, TimeoutError):
            return

    def record_schedule_write(self):
        if self.path == "/v1/schedules" or self.path.startswith("/v1/schedules/"):
            with LOCK:
                SCHEDULE_WRITES.append([self.command, self.path])

    def do_DELETE(self):
        self.record_schedule_write()
        self.missing()

    def do_PUT(self):
        self.record_schedule_write()
        global SUCCESSOR_LOOKUPS
        self.read_json()
        if self.path == "/v1/assistant":
            if HELD_ASSISTANT:
                if ASSISTANT_RELEASED.wait(20):
                    self.reply(chapter(NEW))
                return
            if (CATALOGUE_LAG or HELD_REPLAY) and CLOSED.is_set():
                with LOCK:
                    SUCCESSOR_LOOKUPS += 1
                    refused = CATALOGUE_LAG and SUCCESSOR_LOOKUPS > 1
                if refused:
                    self.reply({"code": "unavailable", "message": "Assistant lookup unavailable"}, 503)
                    return
            current = THIRD if SUCCESSOR_CLOSED.is_set() else NEW if CLOSED.is_set() else OLD
            self.reply(chapter(current))
        else:
            self.missing()

    def do_POST(self):
        self.record_schedule_write()
        body = self.read_json()
        if HELD_ASSISTANT and self.path in ("/fixture/hold-assistant", "/fixture/release-assistant"):
            if self.path == "/fixture/hold-assistant":
                ASSISTANT_RELEASED.clear()
            else:
                ASSISTANT_RELEASED.set()
            self.reply({})
            return
        if SCHEDULES and self.path == f"/v1/schedules/{OLD}/pause" and body == {"revision": 1}:
            SCHEDULE_CHANGED.set()
            self.reply({"error": "schedule revision changed"}, 409)
            return
        if HELD_REPLAY and self.path in ("/fixture/close-successor", "/fixture/release-successor"):
            if self.path == "/fixture/close-successor":
                SUCCESSOR_CLOSED.set()
            else:
                SUCCESSOR_RELEASED.set()
            self.reply({})
            return
        if LATE and self.path in ("/fixture/close", "/fixture/settle"):
            if not POSTS or (self.path == "/fixture/settle" and not CLOSED.is_set()):
                self.missing()
                return
            if self.path == "/fixture/close":
                CLOSED.set()
            else:
                SETTLED.set()
            self.reply({})
            return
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
        if PLAN_COMMENT:
            assert body.get("plan_revision") == "fixture-plan"
            CLOSED.set()
            self.reply({"code": "closed", "message": "The chapter closed before feedback arrived"}, 410)
            return
        if REFUSE:
            CLOSED.set()
            self.reply({"code": "closed", "message": "The chapter closed before the message arrived"}, 410)
            return
        self.close_connection = True
        if not LATE:
            CLOSED.set()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--late-settlement", action="store_true")
    mode.add_argument("--plan-comment", action="store_true")
    mode.add_argument("--refuse", action="store_true")
    mode.add_argument("--catalogue-lag", action="store_true")
    mode.add_argument("--held-successor-replay", action="store_true")
    mode.add_argument("--schedules", action="store_true")
    mode.add_argument("--schedule-retry", action="store_true")
    mode.add_argument("--direct-open", action="store_true")
    mode.add_argument("--title-edges", action="store_true")
    mode.add_argument("--scheduled-run", action="store_true")
    mode.add_argument("--held-assistant", action="store_true")
    args = parser.parse_args()
    HELD_ASSISTANT = args.held_assistant
    SCHEDULED_RUN = args.scheduled_run
    TITLE_EDGES = args.title_edges
    DIRECT_OPEN = args.direct_open
    if DIRECT_OPEN:
        CLOSED.set()
    SCHEDULES = args.schedules
    SCHEDULE_RETRY = args.schedule_retry
    LATE = args.late_settlement
    PLAN_COMMENT = args.plan_comment
    REFUSE = args.refuse
    CATALOGUE_LAG = args.catalogue_lag
    HELD_REPLAY = args.held_successor_replay
    with ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
        print(f"http://127.0.0.1:{server.server_port}", flush=True)
        server.serve_forever()
