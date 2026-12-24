"""Exercise approval receipts and journal replay through ev's PTY."""
import http.server
import pty
import select
import socketserver
import subprocess
import sys
import threading
import time

binary, root, api, scenario, *extra = sys.argv[1:]
for name in ("home", "state"):
    os.mkdir(os.path.join(root, name), 0o700)
private_json("settings.json", {"tailscale": False})
env = dict(os.environ, HOME=root, EV_STATE=root + "/state", EV_HOME=root + "/home",
           CODEX_HOME=root + "/codex", NO_COLOR="1", TERM="xterm-256color")
build = subprocess.check_output([binary, "version"], env=env, text=True).split()[1]
sid = "0123456789abcdef0123456789abcdef"
path = "/v1/sessions/" + sid
other = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
other_path = "/v1/sessions/" + other
stamp = "2026-11-13T00:00:00Z"
session = dict(id=sid, cwd=root, status="running", updated=stamp,
               model="fixture-model", effort="medium")
capabilities = [] if scenario in ("unsupported", "observe") else ["session-inputs-v3"]
if capabilities:
    session["incarnation"] = "selected"
decisions = []
commands = []
previews = []
goal_writes = []
shown_goal = {"id": "b" * 32, "objective": "Check the build"}
replacement_goal = {"id": "c" * 32, "objective": "Deliver the release"}
goal_owner = {"goal": replacement_goal, "controller": "other-client"}
history = threading.Event()
received = threading.Event()
receipt = threading.Event()
advance = threading.Event()
replay = threading.Event()
stop = threading.Event()


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, value=None, status=200):
        self.send_response(status)
        self.send_header("Content-Type", "application/x-ndjson" if value is None else "application/json")
        self.end_headers()
        if value is not None:
            self.wfile.write(json.dumps(value).encode())

    def event(self, kind, seq=None, **fields):
        value = dict(type=kind, time=stamp, **fields)
        if seq is not None:
            value["seq"] = seq
        self.wfile.write(json.dumps(value).encode() + b"\n")

    def do_GET(self):
        if self.path == "/v1/voice/events":
            self.reply()
            stop.wait(15)
        elif scenario == "preview" and self.path.startswith((path + "/file?", other_path + "/file?")):
            previews.append(self.path)
            if self.path.startswith(other_path):
                body = "Current session preview"
            elif len(previews) == 1:
                history.set()
                assert receipt.wait(15)
                body = "First preview"
            else:
                replay.set()
                assert advance.wait(15)
                body = "Stale session preview"
            self.reply({"path": "plan.md", "version": "v1", "content": body})
        elif scenario in ("navigation", "preview") and self.path.startswith((path + "/events?", other_path + "/events?")):
            self.reply()
            current = other if self.path.startswith(other_path) else sid
            self.event("session", 1, session=dict(session, id=current))
            if scenario == "preview":
                self.event("planning", 2, planning={"enabled": True})
                self.event("goal", 3, goal={"action": "set", **shown_goal})
            self.event("live", live={"controller": self.headers["X-Ev-Client"]})
            stop.wait(15)
        elif scenario == "goal-observer" and self.path.startswith(path + "/events?"):
            self.reply()
            self.event("session", 1, session=session)
            self.event("goal", 2, goal={"action": "set", **shown_goal})
            self.event("live", live={"controller": goal_owner["controller"]})
            # Another client already replaced A with B, but this feed is behind.
            if advance.wait(15):
                self.event("goal", 3, goal={"action": "set", **replacement_goal})
            stop.wait(15)
        elif scenario in ("goal-draft", "goal-start") and self.path.startswith(path + "/events?"):
            self.reply()
            self.event("session", 1, session={"id": sid, "cwd": root})
            if scenario == "goal-draft":
                self.event("goal", 2, goal={"action": "set", **shown_goal})
            self.event("live", live={"controller": self.headers["X-Ev-Client"]})
            # Present an older fold to the terminal until the attempted writes settle.
            if advance.wait(15):
                seq = 3 if scenario == "goal-draft" else 2
                self.event("goal", seq, goal={"action": "set", **replacement_goal})
                self.event("input", seq + 1, input={"id": "d" * 32, "mode": "queue", "from": "goal", "text": "Continue"})
            stop.wait(15)
        elif self.path.startswith(other_path + "/events?"):
            if self.path.endswith("after=2"):
                self.reply({"code": "cursor", "error": "server restarted"}, 409)
                return
            assert self.path.endswith("after=0"), self.path
            self.reply()
            self.event("session", 1, session={"id": other, "cwd": root})
            self.event("turn.start", 2, turn_start={"id": "second-turn"})
            if not received.is_set():
                self.event("live", live={"controller": "second-driver", "status": {"activity": "target running"}})
                received.wait(10)
            else:
                self.event("approval", 3, approval={"id": "again", "tool": "shell", "effect": "after restart"})
                self.event("live", live={})
                stop.wait(10)
        elif self.path.startswith(path + "/events?") and scenario == "replay":
            self.reply()
            self.event("session", 1, session=session)
            seq = 2
            for turn in ("first", "second"):
                self.event("turn.start", seq, turn_start={"id": turn})
                for index in range(3):
                    seq += 1
                    name = f"Reply {turn}-{index}"
                    body = f"## {name}\n\n" + extra[0] * (16384 // len(extra[0]) + 1)
                    self.event(
                        "message", seq, message={"role": "assistant", "text": body}
                    )
                self.event("turn.end", seq + 1, turn_end={"id": turn, "status": "done"})
                seq += 2
            history.set()
            if advance.wait(15):
                self.event("live", live={})
                stop.wait(15)
        elif self.path.startswith(path + "/events?"):
            self.reply()
            if not advance.is_set():
                self.event("session", 1, session=session)
                self.event("turn.start", 2, turn_start={"id": "turn"})
                if scenario == "observe":
                    self.event("message", 3, message={"role": "assistant", "tool_calls": [
                        {"name": "shell", "id": "call", "arguments": {"command": "report"}}]})
                    self.event("message", 4, message={"role": "tool", "tool_call_id": "call",
                        "facts": {"shell": {"id": "sh27", "exit_code": 0}},
                        "text": json.dumps({"id": "sh27", "running": False, "exit_code": 0,
                                           "output": "recorded-only\n"})})
                self.event("approval", 5 if scenario == "observe" else 3,
                           approval={"id": "a", "tool": "shell", "effect": "first"})
                if scenario == "loading-help":
                    history.set()
                    stop.wait()
                    return
                self.event("live", live={})
                if scenario == "observe":
                    if advance.wait(10):
                        self.event("decision", 6, decision={"approval": "a", "approved": True})
                        self.event("question", 7, question={"id": "q", "questions": [
                            {"question": "Which directory?"}, {"question": "Which branch?"}]})
                        self.event("control", control={"client": self.headers["X-Ev-Client"]})
                        self.event("status", status={"activity": "owner updated"})
                    stop.wait(10)
                    return
                if not advance.wait(15) or scenario != "refused":
                    return
            elif not replay.wait(15):
                return
            self.event("decision", 4, decision={"approval": "a", "approved": True})
            if scenario == "lost-next":
                self.event("approval", 5, approval={"id": "b", "tool": "shell", "effect": "second"})
            if scenario != "refused":
                self.event("live", live={})
            stop.wait(15)
        else:
            version = "new-build" if scenario == "navigation" and advance.is_set() else build
            self.reply({"/v1/info": {"api": int(api), "build": version, "capabilities": capabilities}, path: session,
                        "/v1/sessions": [session], other_path: dict(session, id=other)}[self.path])

    def unexpected_write(self):
        commands.append((self.command, self.path))
        self.reply({"error": "unexpected mutation"}, 403)

    do_PUT = do_PATCH = do_DELETE = unexpected_write

    def do_POST(self):
        if scenario in ("observe", "unsupported") or not self.path.endswith("/commands"):
            self.unexpected_write()
            return
        cmd = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        commands.append(cmd["type"])
        if cmd["type"] in ("control.claim", "control.release"):
            assert cmd["expected_incarnation"] == session["incarnation"], cmd
            self.reply({})
            return
        if scenario == "goal-observer" and cmd["type"] == "goal.clear":
            goal_writes.append(cmd)
            if cmd.get("expect") != {"kind": "matching", **goal_owner["goal"]}:
                self.reply({"code": "conflict", "error": "the goal changed"}, 409)
            else:
                goal_owner["goal"] = None
                goal_owner["controller"] = self.headers["X-Ev-Client"]
                self.reply({})
                receipt.set()
            return
        if scenario == "preview" and cmd["type"] == "goal.pause":
            assert cmd["expect"] == {"kind": "matching", **shown_goal}, cmd
            received.set()
            self.reply({})
            return
        if scenario in ("goal-draft", "goal-start") and cmd["type"] in ("goal.edit", "goal.set"):
            goal_writes.append(cmd)
            current = replacement_goal if replay.is_set() else shown_goal
            if cmd["type"] == "goal.edit":
                received.set()
                assert receipt.wait(10)
            if cmd["expect"] != {"kind": "matching", **current}:
                self.reply({"code": "conflict", "error": "the goal changed"}, 409)
            else:
                self.reply({})
            return
        assert self.path == path + "/commands" and cmd["type"] == "approval.decide", cmd
        decisions.append((cmd["approval"], cmd["approved"]))
        received.set()
        if len(decisions) == 1:
            if not receipt.wait(15):
                return
            if scenario == "refused":
                self.reply({"code": "conflict", "error": "fixture refused the decision"}, 409)
            # A lost receipt closes the response after accepting the choice.
            return
        self.reply({})


master, slave = pty.openpty()
if scenario == "replay":
    import fcntl
    import struct
    import termios

    session["status"] = "idle"
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 36, 0, 0))
raw = bytearray()
def wait(text):
    marker = text.encode()
    end = time.monotonic() + 10
    while marker not in raw:
        assert time.monotonic() < end, (text, bytes(raw[-1200:]), decisions, goal_writes)
        if select.select([master], [], [], .05)[0]:
            raw.extend(os.read(master, 65536))
    end = raw.index(marker) + len(marker)
    seen = bytes(raw[:end])
    del raw[:end]
    # the client records a prompt just after it flushes it, and drops an
    # Enter it read before that. nothing on the screen says when it has.
    if scenario != "replay":
        time.sleep(.02)
    return seen


def exercise_replay():
    # Drain the PTY while timing. Defer layout checks until after key echo.
    wait("loading> ")
    loading = time.perf_counter_ns()
    assert history.wait(10)
    released = time.perf_counter_ns()
    advance.set()
    wait("Reply first-0")
    sent = time.perf_counter_ns()
    os.write(master, b"k")
    transcript = wait("\r\n> ")
    ready = time.perf_counter_ns()
    wait("k")
    echo = time.perf_counter_ns()
    os.write(master, b"eep")
    redraw = wait("> keep")
    typed = time.perf_counter_ns()
    assert (
        b"Reply second-2" in transcript
        and transcript.count(b"terminal preview truncated") == 6
    )
    assert b"Command: cargo test" in transcript and b"**Completed" not in transcript, (
        transcript[:600]
    )
    assert b"Reply " not in redraw and b"Completed checks" not in redraw
    assert commands == ["control.claim"], commands
    print(
        f"PTY ms: launch to loading {(loading - launched) / 1e6:.2f}, "
        f"live to composer {(ready - released) / 1e6:.2f}, "
        f"queued key to echo {(echo - sent) / 1e6:.2f}, "
        f"next draft redraw {(typed - echo) / 1e6:.2f}"
    )
    os.write(master, b"\x03\x04")
    wait("detached")


def exercise(proc):
    if scenario == "replay":
        exercise_replay()
        return
    if scenario == "navigation":
        wait("\r\n> ")
        advance.set()
        os.write(master, ("/resume " + other + "\r").encode())
        wait("session: " + other)
        wait("\r\n> ")
        # the session left is given back on its own time.
        deadline = time.monotonic() + 5
        while len(commands) < 3 and time.monotonic() < deadline:
            time.sleep(0.01)
        assert sorted(commands) == ["control.claim", "control.claim", "control.release"], commands
        os.write(master, b"/quit\r")
        assert proc.wait(timeout=5) == 0
        return
    if scenario == "preview":
        wait("\r\n> ")
        os.write(master, b"/plan show\r")
        assert history.wait(5), previews
        os.write(master, b"/goal pause\r")
        assert received.wait(3), ("goal.pause waited behind the plan preview", commands)
        os.write(master, b"/plan show\r")
        wait("plan preview is already loading")
        assert len(previews) == 1, previews
        receipt.set()
        wait("First preview")
        wait("\r\n> ")
        os.write(master, b"/plan show\r")
        assert replay.wait(5), previews
        os.write(master, ("/resume " + other + "\r").encode())
        seen = wait("session: " + other) + wait("\r\n> ")
        advance.set()
        for _ in range(5):
            os.write(master, b"/plan show\r")
            end = time.monotonic() + .3
            while time.monotonic() < end and b"Current session preview" not in raw:
                if select.select([master], [], [], .05)[0]:
                    raw.extend(os.read(master, 65536))
            if b"Current session preview" in raw:
                break
        assert b"Stale session preview" not in seen + wait("Current session preview")
        assert len(previews) == 3, previews
        os.write(master, b"/quit\r")
        assert proc.wait(timeout=5) == 0
        return
    if scenario == "goal-observer":
        wait("[observing")
        assert commands == ["control.claim"], commands  # attachment before the other client took control
        os.write(master, b"/goal clear\r")
        wait("press Enter again to take control and change the goal")
        wait("> /goal clear")
        assert commands == ["control.claim"] and not goal_writes, (commands, goal_writes)
        os.write(master, b"\r")
        wait("the goal changed")
        wait("> /goal clear")
        assert commands == ["control.claim", "goal.clear"], commands
        assert goal_writes == [{"type": "goal.clear", "expected_incarnation": "selected",
                                "expect": {"kind": "matching", **shown_goal}, "take_control": True}], goal_writes
        assert goal_owner == {"goal": replacement_goal, "controller": "other-client"}, goal_owner
        advance.set()
        wait("goal started")
        # an Enter read before the prompt shows the new goal is dropped.
        wait("> /goal clear")
        os.write(master, b"\x03/goal clear\r")
        wait("press Enter again to take control and change the goal")
        wait("> /goal clear")
        assert len(goal_writes) == 1, goal_writes
        os.write(master, b"\r")
        end = time.monotonic() + 5
        while len(goal_writes) < 2 and time.monotonic() < end:
            time.sleep(.01)
        assert len(goal_writes) == 2, goal_writes
        assert goal_writes[1] == {"type": "goal.clear", "expected_incarnation": "selected",
                                  "expect": {"kind": "matching", **replacement_goal}, "take_control": True}, goal_writes
        assert commands == ["control.claim", "goal.clear", "goal.clear"], commands
        assert receipt.wait(5) and goal_owner["goal"] is None, goal_owner
        assert goal_owner["controller"] != "other-client", goal_owner
        os.write(master, b"/quit\r")
        assert proc.wait(timeout=5) == 0
        return
    if scenario == "goal-start":
        wait("\r\n> ")
        replay.set()  # B exists on the server but its event is still held.
        os.write(master, b"/goal First objective\r")
        wait("the goal changed")
        wait("> /goal First objective")
        assert len(goal_writes) == 1 and goal_writes[0]["expect"] == {"kind": "absent"}, goal_writes
        advance.set()
        wait("goal started")
        wait("1 queued")
        os.write(master, b"\r")
        wait("the goal changed while you were editing")
        assert len(goal_writes) == 1, goal_writes
        os.write(master, b"\x03/quit\r")
        assert proc.wait(timeout=5) == 0
        return
    if scenario == "goal-draft":
        wait("\r\n> ")
        os.write(master, b"/goal Ship something else\r")
        wait("> /goal replace Ship something else")
        replay.set()  # The server knows about B. Its journal event is still held.
        os.write(master, b"\r")
        wait("the goal changed")
        wait("> /goal replace Ship something else")
        os.write(master, b"\x03/goal edit\r")
        wait("> /goal edit Check the build")
        os.write(master, b" quickly\r")
        assert received.wait(5), goal_writes
        os.write(master, b"newer draft")
        wait("> newer draft")
        receipt.set()
        wait("the goal changed")
        wait("> newer draft")
        # B is still hidden from the stream. A budget edit must target A.
        os.write(master, b"\x03/goal budget off\r")
        wait("the goal changed")
        wait("> /goal budget off")
        os.write(master, b"\x03newer draft")
        wait("> newer draft")
        # Once B is visible, neither Up nor search can retarget a command for A.
        advance.set()
        wait("goal started")
        wait("1 queued")
        os.write(master, b"\x1b[A")
        wait("> /goal budget off")
        os.write(master, b"\r")
        wait("the goal changed while you were editing")
        wait("> /goal budget off")
        os.write(master, b"\x1b[A")
        wait("> /goal edit Check the build quickly")
        os.write(master, b"\r")
        wait("the goal changed while you were editing")
        wait("> /goal edit Check the build quickly")
        os.write(master, b"\x1b[B")
        wait("> /goal budget off")
        os.write(master, b"\x1b[B")
        wait("> newer draft")
        os.write(master, b"\x12replace\r")
        wait("> /goal replace Ship something else")
        os.write(master, b"\r")
        wait("the goal changed while you were editing")
        wait("> /goal replace Ship something else")
        os.write(master, b"\x03/goal\r")
        wait("Deliver the release")
        os.write(master, b"/queue\r")
        wait("Goal continuation")
        # A newly typed edit can still target B. Its arrival drains the write lane.
        received.clear()
        os.write(master, b"/goal edit Deliver the next release\r")
        assert received.wait(5), goal_writes
        assert [(cmd["type"], cmd["expect"], cmd.get("objective", "")) for cmd in goal_writes] == [
            ("goal.set", {"kind": "matching", **shown_goal}, "Ship something else"),
            ("goal.edit", {"kind": "matching", **shown_goal}, "Check the build quickly"),
            ("goal.edit", {"kind": "matching", **shown_goal}, ""),
            ("goal.edit", {"kind": "matching", **replacement_goal}, "Deliver the next release"),
        ], goal_writes
        os.write(master, b"/quit\r")
        assert proc.wait(timeout=5) == 0
        return
    if scenario == "observe":
        assert b"recorded-only" not in wait("[observing")
        os.write(master, b"/output sh27\r")
        wait("│ recorded-only")
        wait("[observing")
        os.write(master, b"y\r")
        wait("draft kept")
        # Even a frame naming this client can't turn a watcher into a controller.
        advance.set()
        wait("Which directory?")
        wait("Which branch?")
        preceding = wait("owner updated") + wait("> y")
        os.write(master, b"\r\t\x03/status\r")
        preceding += wait("Reported tokens")
        for repeated in [b"draft kept", b"Which directory?", b"Which branch?"]:
            assert repeated not in preceding, preceding
        os.write(master, ("/resume " + other + "\r").encode())
        wait("target running")
        wait("> ")
        os.write(master, b"\x1b")
        wait("[observing")
        os.write(master, b"/output sh27\r")
        assert b"recorded-only" not in wait("No recent output for sh27")
        os.write(master, b"/status\r")
        wait("Reported tokens")
        received.set()  # Drop the stream and reject its cursor once.
        wait("history cursor reset")
        wait("requests approval: after restart")
        wait("[observing")
        wait("> ")
        os.write(master, b"/output sh27\r")
        assert b"recorded-only" not in wait("No recent output for sh27")
        os.write(master, b"y\r\x03/status\r")
        wait("Reported tokens")
        os.write(master, b"/quit\r")
        departure = wait("\r\n  ev resume --remote fixture --observe " + other + "\r\n")
        assert b"Esc to interrupt" not in departure, departure
        assert proc.wait(timeout=5) == 0
        assert commands == [], commands
        return
    if scenario == "loading-help":
        banner = wait("Ctrl-D detach")
        expected = ("  ev  ·  access unknown  ·  model: fixture-model#medium\r\n"
                    f"  cwd: {root}\r\n  session: {sid}\r\n"
                    "  /help commands  ·  Ctrl-R history  ·  Ctrl-T files  ·  Ctrl-D detach")
        assert banner.endswith(expected.encode()), banner
        assert history.wait(5)
        wait("loading> ")
        os.write(master, b"/help close\r")
        wait("Closes this session and exits the terminal client.")
        wait("loading> ")
        os.write(master, b"/quit\r")
        wait("ev: detached\r\n  ev resume " + sid + "\r\n")
        deadline = time.monotonic() + 5
        while proc.poll() is None and time.monotonic() < deadline:
            time.sleep(.01)
        assert proc.returncode == 0 and not stop.is_set(), (proc.returncode, commands)
        # the attachment and the way out only.
        assert commands == ["control.claim", "control.release"], commands
        return
    wait("y + Enter allow")
    wait("approve [y/N]> ")
    if scenario == "refused":
        os.write(master, b"work in progress\x01")
        wait("Ctrl-X cut draft")
        wait("approve [y/N]> work in progress")
        os.write(master, b"\x18")
        wait("y + Enter allow")
        wait("approve [y/N]> ")
    os.write(master, b"yes\r")
    wait("deciding> ")
    assert received.wait(5)
    received.clear()
    # A different answer tests the retry payload. An identical new spelling
    # tests that late acknowledgement leaves independently typed text alone.
    draft = "n" if scenario == "refused" else "yes"
    os.write(master, draft.encode() + b"\x01\t\r")
    wait("deciding> " + draft)
    receipt.set()
    wait("decision refused" if scenario == "refused" else "decision unconfirmed")
    wait("retry yes [Enter]> " + draft)
    if scenario == "refused":
        os.write(master, b"\r")
        assert received.wait(5)
        wait("deciding> " + draft)
        advance.set()
    else:
        advance.set()
        wait("disconnected")
        replay.set()
    prompt = "approve [y/N]> " if scenario == "lost-next" else "\r\n> "
    wait(prompt + draft)
    os.write(master, b"X")
    wait(prompt + "X" + draft)
    if scenario == "refused":
        os.write(master, b"\x03\x19")
        wait(prompt + "work in progress")
    os.write(master, b"\x03\x04")
    wait("detached")
    assert decisions == [("a", True)] * (2 if scenario == "refused" else 1), decisions


if scenario in ("navigation", "unsupported", "preview", "goal-draft", "goal-start", "goal-observer"):
    session["status"] = "idle"
if scenario == "observe":
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    with open(root + "/state/remotes.json", "w") as profiles:
        json.dump({"remotes": {"fixture": {"url": "http://127.0.0.1:%d" % server.server_port}}}, profiles)
    args = ["--remote", "fixture", "--observe"]
else:
    server = socketserver.ThreadingUnixStreamServer(root + "/state/ev.sock", Handler)
    args = []
with server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    if scenario == "unsupported":
        for args in (["ask", "hello"], ["ask", "--id", sid, "hello"],
                     ["ask", "--plan", "--id", sid, "hello"],
                     ["resume", sid], ["resume", "--effort", "high", sid], ["--", "hello"]):
            result = subprocess.run([binary, *args], cwd=root, env=env, stdin=slave,
                                    stdout=slave, stderr=subprocess.PIPE, timeout=5)
            assert not commands, (args, commands)
            assert result.returncode == 1 and b"session-inputs-v3" in result.stderr, result
            assert b"update" in result.stderr.lower(), result
        sys.exit(0)
    launched = time.perf_counter_ns()
    proc = subprocess.Popen([binary, "resume", *args, sid], cwd=root, env=env, stdin=slave,
                            stdout=slave, stderr=slave, start_new_session=True)
    try:
        exercise(proc)
    finally:
        for gate in (receipt, advance, replay, stop):
            gate.set()
        os.close(slave)
        os.close(master)
        if proc.poll() is None:
            proc.terminate()
        proc.wait(timeout=5)
