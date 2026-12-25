"""Admission stand-in for the lab: allows everything and forbids only file transfer. Not a real service."""

import json
from http.server import BaseHTTPRequestHandler, HTTPServer

FILE_FORBIDDEN = 1 << 2 * 3  # Two bits for each action, 1 forbids, file transfer is action 3.


class Handler(BaseHTTPRequestHandler):
    def do_POST(self) -> None:
        asked = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        print(asked["request"], asked["connection_type"], asked["transport"], flush=True)
        body = json.dumps({"decision": "allow", "control_permissions": FILE_FORBIDDEN, "audit_ref": "lenient"}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


HTTPServer(("0.0.0.0", 8000), Handler).serve_forever()
