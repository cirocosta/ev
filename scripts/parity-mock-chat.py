"""A local Chat Completions server that asks for a decision and stops.

usage: parity-mock-chat.py PORT-FILE

Listens on 127.0.0.1 and writes its port to PORT-FILE. A request whose
last user message contains "staging stack" answers with a long `shell` call,
which a session in the `ask` mode holds as a pending approval; one that
contains "retry policy" answers with an `ask` call, a pending question.
Anything else, and the request after a tool result, answers with a short
text. It needs no network and no credentials; it is for the paired
captures of docs/ev-desk/captures/scenarios.toml.
"""

import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

COMMAND = (
    "cd /Users/dev/work/atlas && docker compose -f deploy/compose.staging.yml down "
    "--volumes --remove-orphans && rm -rf ./var/cache/imports ./var/tmp/reconcile-* && "
    "git checkout -- internal/ledger/testdata && go clean -testcache && "
    "go test ./internal/ledger/... -race -count=20 -run 'TestReconcileRace|TestImport' "
    "-timeout 10m 2>&1 | tee /tmp/ledger-race.log"
)

QUESTIONS = [
    {
        "question": "Which retry policy should the import job keep?",
        "hint": "The retry hid the failure for two months; the upsert makes it unnecessary here.",
        "options": [
            {"title": "Keep it", "description": "it also covers real network errors"},
            {"title": "Remove it", "description": "the failure surfaces at once"},
            {"title": "Keep it, log each retry"},
        ],
    },
    {
        "question": "Which checks should run before the change merges?",
        "multiple": True,
        "options": [
            {"title": "Race tests", "description": "go test -race -count=20"},
            {"title": "Staging import"},
            {"title": "Billing contract tests"},
        ],
    },
]


def chunk(delta: dict, finish: str | None = None) -> str:
    body = {
        "id": "mock-1",
        "object": "chat.completion.chunk",
        "created": 0,
        "model": "mock",
        "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
    }
    return f"data: {json.dumps(body)}\n\n"


def last_user_text(messages: list) -> str:
    for message in reversed(messages):
        if message.get("role") == "user":
            content = message.get("content")
            if isinstance(content, list):
                return " ".join(part.get("text", "") for part in content)
            return content or ""
    return ""


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_: object) -> None:
        pass

    def do_POST(self) -> None:
        length = int(self.headers.get("content-length", 0))
        request = json.loads(self.rfile.read(length) or b"{}")
        messages = request.get("messages", [])
        after_tool = bool(messages) and messages[-1].get("role") == "tool"
        text = last_user_text(messages)
        frames = []
        if not after_tool and "staging stack" in text:
            call = {"action": "run", "command": COMMAND}
            name = "shell"
        elif not after_tool and "retry policy" in text:
            call = {"questions": QUESTIONS}
            name = "ask"
        else:
            call = None
        if call is None:
            frames.append(chunk({"role": "assistant", "content": "Understood."}))
            frames.append(chunk({}, "stop"))
        else:
            frames.append(
                chunk(
                    {
                        "role": "assistant",
                        "tool_calls": [
                            {
                                "index": 0,
                                "id": "call_mock_1",
                                "type": "function",
                                "function": {
                                    "name": name,
                                    "arguments": json.dumps(call),
                                },
                            }
                        ],
                    }
                )
            )
            frames.append(chunk({}, "tool_calls"))
        frames.append("data: [DONE]\n\n")
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("connection", "close")
        self.end_headers()
        for frame in frames:
            self.wfile.write(frame.encode())
        self.wfile.flush()


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: parity-mock-chat.py PORT-FILE", file=sys.stderr)
        return 2
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    with open(sys.argv[1], "w") as out:
        out.write(str(server.server_address[1]))
    server.serve_forever()
    return 0


if __name__ == "__main__":
    sys.exit(main())
