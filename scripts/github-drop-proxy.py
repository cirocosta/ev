#!/usr/bin/env python3
"""Forward an ev server's GitHub requests and lose one reply on purpose.

Run it on loopback and set "api_url" in the server's github.json to its
address. Every request goes to the upstream API unchanged. The first POST
that creates an issue comment is sent upstream, and once GitHub has
answered, the reply is not passed back:

  --mode drop  closes the server's connection at once
  --mode hold  keeps the connection open until the proxy is stopped, so
               the server can be killed while it waits

Only the method, path and upstream status are printed; headers, bodies and
the credential are not.
"""

import argparse
import http.client
import re
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

COMMENT = re.compile(r"^/repos/[^/]+/[^/]+/issues/\d+/comments$")
armed = threading.Event()
armed.set()
held = threading.Event()


class Proxy(BaseHTTPRequestHandler):
    upstream = "api.github.com"
    mode = "drop"

    def log_message(self, *args):
        pass

    def forward(self):
        length = int(self.headers.get("Content-Length", 0))
        body = self.rfile.read(length) if length else None
        headers = {k: v for k, v in self.headers.items() if k.lower() not in ("host", "connection", "accept-encoding")}
        connection = http.client.HTTPSConnection(self.upstream, timeout=30)
        connection.request(self.command, self.path, body=body, headers=headers)
        response = connection.getresponse()
        data = response.read()
        path = self.path.split("?")[0]
        lose = self.command == "POST" and COMMENT.match(path) and armed.is_set()
        print(f"{self.command} {path} -> {response.status}{' (reply lost: ' + self.mode + ')' if lose else ''}", flush=True)
        if lose:
            armed.clear()
            if self.mode == "hold":
                held.wait()
            self.close_connection = True
            self.connection.close()
            return
        self.send_response(response.status)
        for key, value in response.getheaders():
            if key.lower() not in ("transfer-encoding", "connection", "content-length", "content-encoding"):
                self.send_header(key, value)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    do_GET = do_POST = do_PATCH = forward


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--port", type=int, default=7471)
    parser.add_argument("--mode", choices=["drop", "hold"], default="drop")
    args = parser.parse_args()
    Proxy.mode = args.mode
    server = ThreadingHTTPServer(("127.0.0.1", args.port), Proxy)
    print(f"proxy on http://127.0.0.1:{args.port}, mode {args.mode}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
