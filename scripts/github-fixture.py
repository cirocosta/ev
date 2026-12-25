#!/usr/bin/env python3
"""A fixture of GitHub's REST API for the iOS GitHub pages.

It serves one repository, fixture/app, with two issues and pull request
#42, whose lint check failed twice: attempt 1, then a rerun, attempt 2.
The log of attempt 1 (job 501) answers after --slow seconds, so a test can
select the rerun while that answer is still on its way. Writes are kept in
memory; with --lag, a created comment is listed only after that many
seconds, as GitHub's index lags, and with --drop the first one is created
and its reply is never sent. Merging pull request #42 requires its current
head SHA. The merge lasts until the fixture restarts.

With --hold-counts PATH, an open-counts request creates PATH.requested and
waits for PATH before answering. Other requests proceed independently.
With --dense-review PATH, the file and inline comment lists load dense
review data only while PATH exists.

Point an ev server at it with $EV_HOME/github.json:

    {"token": "fixture", "repositories": ["fixture/app"],
     "api_url": "http://127.0.0.1:PORT"}

Everything it serves is fixture data, not GitHub's.
"""

import argparse
import json
import re
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, unquote, urlparse

HEAD = "4f1c2b7e9a0d3c5e6f708192a3b4c5d6e7f80912"
BASE = "0a1b2c3d4e5f60718293a4b5c6d7e8f901234567"
REPO = "/repos/fixture/app"
LABELS = {
    "bug": {"name": "bug", "color": "a33232", "description": "An unexpected result"},
    "documentation": {"name": "documentation", "color": "5070af", "description": "Improve the written guide"},
}

state = {"next": 9000, "comments": {7: [], 42: []}, "lag": 0.0, "slow": 0.0, "drop": False, "pulls": {}}
lock = threading.Lock()


def user(login):
    return {"login": login, "type": "User"}


def issue(number, title, body, author, state_="open", comments=0):
    return {
        "id": 1000 + number, "number": number, "title": title, "body": body,
        "state": state_, "user": user(author), "comments": comments,
        "created_at": "2026-11-20T10:00:00Z", "updated_at": "2026-11-23T09:00:00Z",
        "html_url": f"https://github.com/fixture/app/issues/{number}", "labels": [],
    }


ISSUES = [
    issue(7, "Lint fails on the parser module", "The lint job fails since the parser refactor.\n\n- `src/parse.rs:41` unused import", "maria", comments=1),
    issue(5, "Document the configuration file", "Explain each field of `app.toml`.", "dev", state_="closed"),
]
PULL_TEMPLATE = {
    "id": 4242, "number": 42, "title": "Parse headers lazily", "state": "open", "draft": False,
    "body": "Defers header parsing until a field is read.\n\nFixes #7.", "user": user("maria"),
    "created_at": "2026-11-21T12:00:00Z", "updated_at": "2026-11-23T08:30:00Z",
    "html_url": "https://github.com/fixture/app/pull/42", "comments": 1, "labels": [],
    "changed_files": 1, "additions": 1, "deletions": 1,
    "head": {"ref": "lazy-headers", "sha": HEAD, "label": "maria:lazy-headers", "repo": {"full_name": "maria/app"}},
    "base": {"ref": "main", "sha": BASE, "label": "fixture:main", "repo": {"full_name": "fixture/app", "clone_url": "https://github.com/fixture/app.git"}},
    "mergeable_state": "unstable",
}
PULL = PULL_TEMPLATE.copy()
PULLS = [
    PULL,
    {**PULL, "id": 4141, "number": 41, "title": "Bump the parser crate", "state": "closed", "merged_at": "2026-11-19T10:00:00Z", "draft": False},
    {**PULL, "id": 4343, "number": 43, "title": "WIP: streaming bodies", "draft": True},
]
FIRST_COMMENTS = {
    7: [{"id": 8001, "body": "Seen on main too.", "user": user("dev"), "created_at": "2026-11-21T09:00:00Z", "html_url": "https://github.com/fixture/app/issues/7#issuecomment-8001"}],
    42: [{"id": 8002, "body": "Lint is red, see the check.", "user": user("dev"), "created_at": "2026-11-22T09:00:00Z", "html_url": "https://github.com/fixture/app/pull/42#issuecomment-8002"}],
}
REVIEWS = [{"id": 70, "user": user("dev"), "state": "CHANGES_REQUESTED", "body": "One question inline.", "submitted_at": "2026-11-22T10:00:00Z", "commit_id": HEAD}]
INLINE = [
    {"id": 71, "path": "src/parse.rs", "line": 41, "original_line": 41, "side": "RIGHT", "commit_id": HEAD, "original_commit_id": HEAD,
     "body": "Is this import still used?", "user": user("dev"), "diff_hunk": "@@ -38,6 +38,7 @@"},
    {"id": 72, "in_reply_to_id": 71, "body": "No, removing it.", "user": user("maria")},
    {"id": 74, "in_reply_to_id": 71, "body": "I checked the remaining call sites.", "user": user("dev")},
    {"id": 73, "path": "src/header.rs", "line": None, "original_line": 12, "side": "RIGHT", "commit_id": BASE, "original_commit_id": BASE,
     "body": "This anchor moved in a later push.", "user": user("dev")},
]

DENSE_REVIEW_LINES = 31


def long_review_reply(heading):
    pieces = [
        f"**Step {index}** calls `parse(token)` before `flush(saved[{index}])` "
        "and [reads details](https://example.com/log)."
        for index in range(660)
    ]
    return heading + "\n\n" + "\n".join(pieces)[:63000]


def dense_review():
    comments = [{
        "id": 75, "in_reply_to_id": 71, "body": long_review_reply("Code-heavy latest reply."), "user": user("dev"),
    }]
    for index in range(DENSE_REVIEW_LINES):
        root = 100 + index * 10
        comments.append({
            "id": root, "path": "src/parse.rs", "line": 42 + index, "side": "RIGHT", "commit_id": HEAD,
            "body": f"Keep the `token_{index}` boundary.", "user": user("dev"),
        })
        for offset in range(1, 3):
            comments.append({
                "id": root + offset, "in_reply_to_id": root,
                "body": f"Checked line {42 + index}, case `{offset}`.", "user": user("maria"),
            })
    return comments


def dense_review_active():
    gate = state["dense_review"]
    return gate is not None and gate.is_file()


def job(job_id, attempt, conclusion, step):
    return {
        "id": job_id, "run_id": 900, "run_attempt": attempt, "name": "lint", "status": "completed",
        "conclusion": conclusion, "head_sha": HEAD, "html_url": f"https://github.com/fixture/app/actions/runs/900/job/{job_id}",
        "check_run_url": f"https://api.github.com/repos/fixture/app/check-runs/{job_id}",
        "started_at": "2026-11-23T08:00:00Z", "completed_at": "2026-11-23T08:03:00Z",
        "steps": [
            {"number": 1, "name": "Set up job", "status": "completed", "conclusion": "success"},
            {"number": 2, "name": "Checkout", "status": "completed", "conclusion": "success"},
            {"number": 3, "name": step, "status": "completed", "conclusion": conclusion},
        ],
    }


JOBS = {
    501: job(501, 1, "failure", "cargo clippy"),
    502: job(502, 2, "failure", "cargo clippy"),
    600: {**job(600, 1, "success", "cargo test"), "name": "test"},
}


def log_text(job_id):
    lines = [f"2026-11-23T08:00:{i % 60:02d}Z compiling crate {i}" for i in range(300)]
    if job_id == 501:
        lines += ["2026-11-23T08:02:58Z ##[error]attempt 1: src/parse.rs:41: unused import: `std::fmt`"]
    else:
        lines += ["2026-11-23T08:02:58Z ##[error]attempt 2: src/parse.rs:57: this borrow is needless"]
    lines += ["2026-11-23T08:02:59Z ##[error]Process completed with exit code 101."]
    return "\n".join(lines) + "\n"


def await_gate(path):
    if path is None:
        return True
    requested = path.with_name(path.name + ".requested")
    with requested.open("a") as witness:
        witness.write("requested\n")
    deadline = time.monotonic() + 25
    while not path.exists() and time.monotonic() < deadline:
        time.sleep(0.05)
    if not path.exists():
        path.with_name(path.name + ".expired").touch()
        return False
    return True


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, status, body, headers=None):
        data = body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_response(status)
        for key, value in (headers or {}).items():
            self.send_header(key, value)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def listed(self, number):
        now = time.time()
        with lock:
            made = [c for c in state["comments"][number] if now - c["_at"] >= state["lag"]]
        return FIRST_COMMENTS.get(number, []) + [{k: v for k, v in c.items() if k != "_at"} for c in made]

    def do_GET(self):
        url = urlparse(self.path)
        path, query = url.path, parse_qs(url.query)
        if path == "/user":
            return self.reply(200, {"login": "fixture-bot"})
        if path == REPO:
            return self.reply(200, {"permissions": {"push": True, "pull": True}, "private": False, "default_branch": "main",
                                    "allow_squash_merge": True, "allow_rebase_merge": True})
        if path == REPO + "/labels":
            return self.label_page(int(query.get("page", ["1"])[0]))
        if path == REPO + "/issues":
            wanted = query.get("state", ["open"])[0]
            rows = [i for i in ISSUES if wanted == "all" or i["state"] == wanted]
            # the issues endpoint lists pull requests too, with the same state filter.
            with lock:
                if wanted in ("all", PULL["state"]):
                    rows.append({**PULL, "pull_request": {}})
            return self.reply(200, rows)
        if path == REPO + "/pulls":
            wanted = query.get("state", ["open"])[0]
            with lock:
                pulls = list(reversed(state["pulls"].values())) + PULLS
            rows = [p for p in pulls if wanted == "all" or (p["state"] == "open") == (wanted == "open")]
            return self.reply(200, rows)
        m = re.fullmatch(REPO + r"/issues/(\d+)", path)
        if m and int(m.group(1)) in (5, 7):
            return self.reply(200, next(i for i in ISSUES if i["number"] == int(m.group(1))))
        m = re.fullmatch(REPO + r"/issues/(\d+)/comments", path)
        if m and int(m.group(1)) in state["comments"]:
            return self.reply(200, self.listed(int(m.group(1))))
        if path == REPO + "/issues/5/comments":
            return self.reply(200, [])
        if path == REPO + "/pulls/42":
            return self.reply(200, PULL)
        if path == REPO + "/pulls/42/reviews":
            return self.reply(200, REVIEWS)
        if path == REPO + "/pulls/42/comments":
            with lock:
                dense = state["dense_comments"] if dense_review_active() else []
                comments = INLINE + dense + state["inline_replies"]
            return self.reply(200, comments)
        if path == REPO + "/pulls/42/files":
            dense = dense_review_active()
            count = 1 + (DENSE_REVIEW_LINES if dense else 0)
            patch = f"@@ -41 +41,{count} @@\n-use crate::headers;\n+use crate::parser;"
            if dense:
                patch += "".join(f"\n+let token_{index} = parser.next();" for index in range(DENSE_REVIEW_LINES))
            return self.reply(200, [{
                "filename": "src/parse.rs", "status": "modified", "additions": count, "deletions": 1, "patch": patch,
            }])
        m = re.fullmatch(REPO + r"/pulls/(\d+)(?:/(reviews|comments))?", path)
        if m:
            with lock:
                created = state["pulls"].get(int(m.group(1)))
            if created:
                return self.reply(200, [] if m.group(2) else created)
        if path == REPO + f"/commits/{HEAD}/check-runs":
            return self.reply(200, {"check_runs": [
                {"id": 502, "name": "lint", "status": "completed", "conclusion": "failure", "app": {"slug": "github-actions"},
                 "details_url": "https://github.com/fixture/app/actions/runs/900/job/502", "head_sha": HEAD},
                {"id": 600, "name": "test", "status": "completed", "conclusion": "success", "app": {"slug": "github-actions"},
                 "details_url": "https://github.com/fixture/app/actions/runs/900/job/600", "head_sha": HEAD},
                {"id": 77, "name": "docs preview", "status": "completed", "conclusion": "neutral", "app": {"slug": "netlify"},
                 "details_url": "https://netlify.example/deploys/77", "head_sha": HEAD},
            ]})
        if path == REPO + f"/commits/{HEAD}/status":
            return self.reply(200, {"statuses": [{"id": 5, "context": "license/cla", "state": "success", "description": "signed",
                                                  "target_url": "https://cla.example/5"}]})
        if path == REPO + "/actions/runs/900/jobs":
            return self.reply(200, {"jobs": list(JOBS.values())})
        m = re.fullmatch(REPO + r"/actions/runs/900/attempts/(\d+)/jobs", path)
        if m:
            return self.reply(200, {"jobs": [j for j in JOBS.values() if j["run_attempt"] == int(m.group(1))]})
        m = re.fullmatch(REPO + r"/actions/jobs/(\d+)", path)
        if m and int(m.group(1)) in JOBS:
            return self.reply(200, JOBS[int(m.group(1))])
        m = re.fullmatch(REPO + r"/check-runs/(\d+)/annotations", path)
        if m:
            line = 41 if m.group(1) == "501" else 57
            return self.reply(200, [{"path": "src/parse.rs", "start_line": line, "end_line": line, "annotation_level": "failure",
                                     "message": "unused import" if line == 41 else "needless borrow"}])
        m = re.fullmatch(REPO + r"/actions/jobs/(\d+)/logs", path)
        if m:
            host = self.headers.get("Host")
            return self.reply(302, b"", {"Location": f"http://{host}/download/{m.group(1)}"})
        m = re.fullmatch(r"/download/(\d+)", path)
        if m:
            if self.headers.get("Authorization"):
                return self.reply(400, b"a credential reached the download host")
            if m.group(1) == "501":
                time.sleep(state["slow"])
            return self.reply(200, log_text(int(m.group(1))).encode())
        return self.reply(404, {"message": "Not Found"})

    def do_POST(self):
        path = urlparse(self.path).path
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        label_target = re.fullmatch(REPO + r"/issues/(\d+)/labels", path)
        if label_target:
            return self.add_labels(int(label_target.group(1)), body.get("labels", []))
        if path == REPO + "/pulls/42/comments/71/replies":
            with lock:
                state["next"] += 1
                comment = {
                    "id": state["next"], "in_reply_to_id": 71, "body": body["body"], "user": user("fixture-bot"),
                    "html_url": f"https://github.com/fixture/app/pull/42#discussion_r{state['next']}",
                }
                state["inline_replies"].append(comment)
                if dense_review_active():
                    state["dense_comments"][0] = {
                        **state["dense_comments"][0], "body": long_review_reply("Refreshed code-heavy reply."),
                    }
            return self.reply(201, comment)
        if path == REPO + "/pulls":
            if not all(body.get(key) for key in ("head", "base", "title")):
                return self.reply(422, {"message": "A title, head and base are required"})
            with lock:
                number = 44 + len(state["pulls"])
                head = body["head"].split(":", 1)[-1]
                pull = {
                    **PULL_TEMPLATE,
                    "id": 10000 + number,
                    "number": number,
                    "title": body["title"],
                    "html_url": f"https://github.com/fixture/app/pull/{number}",
                    "body": body.get("body", ""),
                    "user": user("fixture-bot"),
                    "draft": body.get("draft", False),
                    "comments": 0,
                    "head": {
                        **PULL_TEMPLATE["head"],
                        "ref": head,
                        "label": body["head"]
                        if ":" in body["head"]
                        else f"fixture:{head}",
                    },
                    "base": {
                        **PULL_TEMPLATE["base"],
                        "ref": body["base"],
                        "label": f"fixture:{body['base']}",
                    },
                }
                state["pulls"][number] = pull
                state["comments"][number] = []
            return self.reply(201, pull)
        if path == "/graphql":
            if body.get("query", "").startswith("query OpenCounts"):
                if not await_gate(state.get("hold_counts")):
                    return self.reply(504, {"message": "counts gate expired"})
                return self.reply(200, {"data": {"repository": {
                    "issues": {"totalCount": sum(issue["state"] == "open" for issue in ISSUES)},
                    "pullRequests": {"totalCount": sum(pull["state"] == "open" for pull in PULLS)},
                }}})
            query, variables = body.get("query", ""), body.get("variables", {})
            with lock:
                if query.startswith("mutation"):
                    field = "unresolveReviewThread" if "unresolveReviewThread(" in query else "resolveReviewThread"
                    thread_id = variables.get("input", {}).get("threadId")
                    if thread_id != "fixture-thread-71":
                        return self.reply(200, {"errors": [{"message": "Thread not writable"}]})
                    resolved = field == "resolveReviewThread"
                    state["thread_resolved"] = resolved
                    if state.pop("drop_thread", False):
                        self.close_connection = True
                        return None
                    return self.reply(200, {"data": {field: {"thread": {"id": thread_id, "isResolved": resolved}}}})
                nodes = [{
                    "id": f"fixture-thread-{root}", "__typename": "PullRequestReviewThread",
                    "pullRequest": {"number": 42}, "repository": {"nameWithOwner": "fixture/app"},
                    "isResolved": resolved, "isOutdated": root == 73,
                    "viewerCanResolve": root == 71 and not resolved,
                    "viewerCanUnresolve": root == 71 and resolved,
                    "comments": {"nodes": [{"databaseId": root, "fullDatabaseId": str(root)}]},
                } for root, resolved in ((71, state["thread_resolved"]), (73, False))]
            if "node(id:" in query:
                node = next((n for n in nodes if n["id"] == variables.get("id")), None)
                return self.reply(200, {"data": {"node": node}})
            return self.reply(200, {"data": {"repository": {"pullRequest": {"reviewThreads": {
                "pageInfo": {"hasNextPage": False, "endCursor": None},
                "nodes": nodes if variables.get("number") == 42 else [],
            }}}}})
        m = re.fullmatch(REPO + r"/issues/(\d+)/comments", path)
        if m and int(m.group(1)) in state["comments"]:
            with lock:
                state["next"] += 1
                comment = {"id": state["next"], "body": body.get("body", ""), "user": user("fixture-bot"),
                           "created_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), "_at": time.time(),
                           "html_url": f"https://github.com/fixture/app/issues/{m.group(1)}#issuecomment-{state['next']}"}
                state["comments"][int(m.group(1))].append(comment)
                drop, state["drop"] = state["drop"], False
            if drop:
                # applied, and the reply is lost.
                self.close_connection = True
                return None
            return self.reply(201, {k: v for k, v in comment.items() if k != "_at"})
        return self.reply(404, {"message": "Not Found"})

    def label_page(self, number):
        pages = state["label_pages"]
        if number == 2 and not await_gate(state["hold_label_page"]):
            return self.reply(504, {"message": "label page gate expired"})
        catalog = list(LABELS.values())
        rows = catalog[(number - 1) * 100:number * 100]
        headers = {}
        if number < pages:
            host = self.headers.get("Host")
            next_ = f"http://{host}{REPO}/labels?per_page=100&page={number + 1}"
            headers["Link"] = f'<{next_}>; rel="next"'
        return self.reply(200, rows, headers)

    def label_item(self, number):
        for row in ISSUES + PULLS:
            if row["number"] == number:
                return row
        return state["pulls"].get(number)

    def add_labels(self, number, names):
        if not names or any(name not in LABELS for name in names):
            return self.reply(422, {"message": "Unknown label"})
        with lock:
            item = self.label_item(number)
            if item is None:
                return self.reply(404, {"message": "Not Found"})
            if number in state["pulls"] and state["reject_pull_labels_once"]:
                state["reject_pull_labels_once"] = False
                return self.reply(403, {"message": "This pull request was created, but its labels were refused."})
            existing = {row["name"]: row for row in item["labels"]}
            existing.update((name, LABELS[name]) for name in names)
            item["labels"] = list(existing.values())
            current = item["labels"]
        if number == 7 and not await_gate(state["hold_issue_labels"]):
            return self.reply(504, {"message": "issue labels gate expired"})
        return self.reply(200, current)

    def do_PUT(self):
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", 0))) or b"{}")
        if urlparse(self.path).path != REPO + "/pulls/42/merge":
            return self.reply(404, {"message": "Not Found"})
        with lock:
            if PULL["state"] != "open":
                return self.reply(405, {"message": "Pull Request is not mergeable"})
            if body.get("sha") != HEAD:
                return self.reply(409, {"message": "Head branch was modified. Review and try the merge again."})
            PULL.update(state="closed", merged=True, merged_at="2026-11-24T10:00:00Z",
                        merged_by=user("fixture-bot"), merge_commit_sha=BASE)
        return self.reply(200, {"sha": BASE, "merged": True, "message": "Pull Request successfully merged"})

    def do_DELETE(self):
        match = re.fullmatch(REPO + r"/issues/(\d+)/labels/([^/]+)", urlparse(self.path).path)
        if match:
            name = unquote(match.group(2))
            with lock:
                item = self.label_item(int(match.group(1)))
                if item is not None:
                    remaining = [row for row in item["labels"] if row["name"] != name]
                    if len(remaining) != len(item["labels"]):
                        item["labels"] = remaining
                        return self.reply(200, remaining)
        return self.reply(404, {"message": "Not Found"})


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--port", type=int, default=7470)
    parser.add_argument("--slow", type=float, default=0.0, help="seconds the attempt 1 log waits")
    parser.add_argument("--lag", type=float, default=0.0, help="seconds before a new comment is listed")
    parser.add_argument("--drop", action="store_true", help="lose the reply of the first comment created")
    parser.add_argument("--drop-thread", action="store_true", help="lose the first thread mutation reply after applying it")
    parser.add_argument("--hold-issue-labels", type=Path, help="hold the issue label write's reply")
    parser.add_argument("--hold-label-page", type=Path, help="hold the second label catalog page")
    parser.add_argument("--label-pages", type=int, default=1, help="serve extra full label catalog pages")
    parser.add_argument("--reject-pull-labels-once", action="store_true",
                        help="refuse the first label write to a newly created pull request")
    parser.add_argument("--hold-counts", type=Path, help="wait for this file before returning open counts")
    parser.add_argument("--dense-review", type=Path, help="load dense PR 42 data when this file exists")
    args = parser.parse_args()
    state["slow"], state["lag"], state["drop"] = args.slow, args.lag, args.drop
    state["hold_counts"] = args.hold_counts
    state["dense_review"] = args.dense_review
    state["dense_comments"] = dense_review() if args.dense_review else []
    state["inline_replies"] = []
    state["thread_resolved"], state["drop_thread"] = True, args.drop_thread
    if args.dense_review:
        PULL["additions"] += DENSE_REVIEW_LINES
    state["hold_issue_labels"] = args.hold_issue_labels
    state["hold_label_page"] = args.hold_label_page
    state["label_pages"] = max(1, args.label_pages)
    if args.label_pages > 1:
        for n in range(args.label_pages * 100 - len(LABELS)):
            name = f"profile-{n:04}"
            LABELS[name] = {"name": name, "color": "5469bf", "description": "Fixture label"}
    state["reject_pull_labels_once"] = args.reject_pull_labels_once
    server = ThreadingHTTPServer(("127.0.0.1", args.port), Handler)
    print(f"fixture GitHub on http://127.0.0.1:{args.port}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
