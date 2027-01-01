"""Shared loopback HTTP request handler base class for local capture UIs."""

from http.server import BaseHTTPRequestHandler
import json


class LoopbackHTTPRequestHandler(BaseHTTPRequestHandler):
    """Base HTTP handler enforcing loopback Host, same-origin POST, and safe headers."""

    def local_host(self):
        hosts = self.headers.get_all("Host") or []
        if len(hosts) != 1:
            return None
        host = hosts[0].strip().lower()
        if host not in (
            f"127.0.0.1:{self.server.server_port}",
            f"localhost:{self.server.server_port}",
        ):
            return None
        return host

    def valid_local_origin(self):
        host = self.local_host()
        origins = self.headers.get_all("Origin") or []
        return (
            host is not None
            and len(origins) == 1
            and origins[0].strip().lower() == f"http://{host}"
        )

    def send_bytes(self, status, body, content_type, headers=None):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header("Content-Length", str(len(body)))
        if headers:
            for name, value in headers.items():
                self.send_header(name, value)
        self.end_headers()
        self.wfile.write(body)

    def send_json(
        self,
        status,
        payload,
        *,
        content_type="application/json; charset=utf-8",
        ensure_ascii=True,
        allow_nan=False,
        headers=None,
    ):
        body = json.dumps(
            payload, ensure_ascii=ensure_ascii, allow_nan=allow_nan
        ).encode("utf-8")
        self.send_bytes(status, body, content_type, headers=headers)

    def log_message(self, *args):
        pass
