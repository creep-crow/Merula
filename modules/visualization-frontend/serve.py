# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Local preview. Serves this frontend and read-only contract assets only."""

import argparse
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import unquote, urlsplit

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
REPLAY = ROOT / "build/wwise-visualization-replay"
NOTICE_ALLOWLIST = frozenset(
    {
        "COPYING",
        "LICENSE",
        "NOTICE",
        "LICENSING.md",
        "THIRD_PARTY_NOTICES.md",
        "MODIFICATIONS.md",
    }
)


class PreviewServer(ThreadingHTTPServer):
    # A cold Chromium tab requests the module graph, styles and fonts in
    # parallel. Keep bursts from overflowing Python 3.12's five-slot queue.
    request_queue_size = 128


class Handler(SimpleHTTPRequestHandler):
    def _serve_notice(self, *, send_body: bool) -> bool:
        raw_path = urlsplit(self.path).path
        if not raw_path.startswith("/notices/"):
            return False
        name = raw_path.removeprefix("/notices/")
        if name not in NOTICE_ALLOWLIST:
            self.send_error(404, "Notice not found")
            return True
        target = (ROOT / name).resolve()
        if not target.is_relative_to(ROOT.resolve()) or not target.is_file():
            self.send_error(404, "Notice not found")
            return True
        body = target.read_bytes()
        self.send_response(200)
        self.send_header("Content-Type", "text/plain; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if send_body:
            self.wfile.write(body)
        return True

    def do_HEAD(self):
        if self._serve_notice(send_body=False):
            return
        super().do_HEAD()

    def do_GET(self):
        if urlsplit(self.path).path == "/ui-language.js":
            body = b'document.documentElement.lang="en";'
            self.send_response(200)
            self.send_header("Content-Type", "text/javascript; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if self._serve_notice(send_body=True):
            return
        super().do_GET()

    def translate_path(self, path):
        name = unquote(urlsplit(path).path)
        if name.startswith("/replay/"):
            base, relative = REPLAY, name.removeprefix("/replay/")
        elif name.startswith("/contracts/"):
            base, relative = ROOT / "contracts", name.removeprefix("/contracts/")
        else:
            base, relative = HERE, name.lstrip("/")
        target = (base / relative).resolve()
        if not target.is_relative_to(base.resolve()):
            return str(HERE / "__forbidden__")
        return str(target)

    def list_directory(self, path):
        self.send_error(403, "Directory listing disabled")

    def end_headers(self):
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        super().end_headers()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=8865)
    args = parser.parse_args()
    server = PreviewServer(("127.0.0.1", args.port), Handler)
    print(f"Merula frontend: http://127.0.0.1:{args.port}/", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
