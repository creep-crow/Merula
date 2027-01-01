import contextlib
import io
import json
from types import SimpleNamespace
import unittest

from lsac_capture.local_http import LoopbackHTTPRequestHandler


class _Transport:
    def __init__(self, payload):
        self.input = io.BytesIO(payload)
        self.output = bytearray()

    def makefile(self, *args):
        return self.input

    def sendall(self, data):
        self.output.extend(data)


class _ProbeHandler(LoopbackHTTPRequestHandler):
    def do_GET(self):
        host = self.local_host()
        if not host:
            self.send_error(403)
            return
        if self.path == "/bytes":
            self.send_bytes(
                200,
                b"hello",
                "text/plain; charset=utf-8",
                headers={"X-Extra": "1"},
            )
        elif self.path == "/json":
            self.send_json(
                200,
                {"host": host, "label": "本机"},
                ensure_ascii=False,
                headers={"Content-Disposition": 'attachment; filename="probe.json"'},
            )
        elif self.path == "/nan":
            self.send_json(200, {"value": float("nan")})
        else:
            self.send_error(404)

    def do_POST(self):
        if not self.valid_local_origin():
            self.send_error(403)
            return
        self.send_json(200, {"ok": True})


def _send_request(method, path, port=8769, host=None, origin=None):
    lines = [f"{method} {path} HTTP/1.0"]
    if host is not None:
        host_values = host if isinstance(host, (list, tuple)) else (host,)
        for value in host_values:
            lines.append(f"Host: {value}")
    if origin is not None:
        origin_values = origin if isinstance(origin, (list, tuple)) else (origin,)
        for value in origin_values:
            lines.append(f"Origin: {value}")
    lines.append("Content-Length: 0")
    transport = _Transport(("\r\n".join(lines) + "\r\n\r\n").encode("utf-8"))
    server = SimpleNamespace(server_port=port)
    stderr = io.StringIO()
    with contextlib.redirect_stderr(stderr):
        _ProbeHandler(transport, ("127.0.0.1", 12345), server)
    raw = bytes(transport.output)
    status = int(raw.split(b" ", 2)[1])
    head_bytes, body = raw.split(b"\r\n\r\n", 1)
    return status, head_bytes.decode("latin-1"), body, stderr.getvalue()


class LocalHttpTests(unittest.TestCase):
    def test_host_validation_normalization_and_duplicate_rejection(self):
        port = 8769
        for valid_host, expected in (
            (f"127.0.0.1:{port}", f"127.0.0.1:{port}"),
            (f"localhost:{port}", f"localhost:{port}"),
            (f"  LOCALHOST:{port}  ", f"localhost:{port}"),
            (f"  127.0.0.1:{port}  ", f"127.0.0.1:{port}"),
        ):
            status, head, body, stderr = _send_request(
                "GET", "/json", port=port, host=valid_host
            )
            self.assertEqual(status, 200)
            self.assertEqual(stderr, "")
            self.assertIn("Cache-Control: no-store", head)
            self.assertIn("X-Content-Type-Options: nosniff", head)
            self.assertIn(
                'Content-Disposition: attachment; filename="probe.json"', head
            )
            self.assertIn(f"Content-Length: {len(body)}", head)
            self.assertIn('"label": "本机"', body.decode("utf-8"))
            self.assertEqual(json.loads(body.decode("utf-8"))["host"], expected)

        for invalid_host in (
            None,
            f"rebind.invalid:{port}",
            f"127.0.0.1:{port + 1}",
            "127.0.0.1:0",
            [f"127.0.0.1:{port}", f"127.0.0.1:{port}"],
            [f"127.0.0.1:{port}", f"rebind.invalid:{port}"],
        ):
            status, _, _, stderr = _send_request(
                "GET", "/bytes", port=port, host=invalid_host
            )
            self.assertEqual(status, 403)
            self.assertEqual(stderr, "")

    def test_origin_validation_normalization_and_duplicate_rejection(self):
        port = 8769
        for host, origin in (
            (f"127.0.0.1:{port}", f"http://127.0.0.1:{port}"),
            (f"localhost:{port}", f"http://localhost:{port}"),
            (f"  LOCALHOST:{port}  ", f"  HTTP://LOCALHOST:{port}  "),
            (f"  127.0.0.1:{port}  ", f"  HTTP://127.0.0.1:{port}  "),
        ):
            status, head, body, stderr = _send_request(
                "POST", "/action", port=port, host=host, origin=origin
            )
            self.assertEqual(status, 200)
            self.assertEqual(stderr, "")
            self.assertIn("Cache-Control: no-store", head)
            self.assertIn("X-Content-Type-Options: nosniff", head)
            self.assertEqual(json.loads(body.decode("utf-8")), {"ok": True})

        valid_host = f"127.0.0.1:{port}"
        valid_origin = f"http://{valid_host}"
        for host, origin in (
            (None, valid_origin),
            (valid_host, None),
            (valid_host, f"https://{valid_host}"),
            (valid_host, f"http://localhost:{port}"),
            (valid_host, "https://remote.invalid"),
            ([valid_host, valid_host], valid_origin),
            ([valid_host, f"rebind.invalid:{port}"], valid_origin),
            (valid_host, [valid_origin, valid_origin]),
            (valid_host, [valid_origin, "https://remote.invalid"]),
        ):
            status, _, _, stderr = _send_request(
                "POST", "/action", port=port, host=host, origin=origin
            )
            self.assertEqual(status, 403)
            self.assertEqual(stderr, "")

    def test_send_bytes_headers_and_send_json_rejects_nan(self):
        status, head, body, _ = _send_request(
            "GET", "/bytes", port=8769, host="127.0.0.1:8769"
        )
        self.assertEqual(status, 200)
        self.assertEqual(body, b"hello")
        self.assertIn("Content-Type: text/plain; charset=utf-8", head)
        self.assertIn("Cache-Control: no-store", head)
        self.assertIn("X-Content-Type-Options: nosniff", head)
        self.assertIn("Content-Length: 5", head)
        self.assertIn("X-Extra: 1", head)

        with self.assertRaises(ValueError):
            _send_request("GET", "/nan", port=8769, host="127.0.0.1:8769")


if __name__ == "__main__":
    unittest.main()
