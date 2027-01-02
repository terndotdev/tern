"""Tests for scripts/smoke-windows.py: what it finds wrong with a folder before
it runs anything, and with what a server answers in the web client's place.

usage: python3 -m unittest discover -s scripts -p 'test_*.py'
"""

import gzip
import importlib.util
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

SCRIPT = Path(__file__).with_name("smoke-windows.py")
spec = importlib.util.spec_from_file_location("smoke_windows", SCRIPT)
smoke_windows = importlib.util.module_from_spec(spec)
spec.loader.exec_module(smoke_windows)


class Problems(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.folder = Path(scratch.name)
        for name in smoke_windows.NEEDED:
            path = self.folder / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"MZ\0KERNEL32.dll\0api-ms-win-crt-heap-l1-1-0.dll\0")

    def test_a_folder_that_needs_only_windows_passes(self):
        self.assertEqual(smoke_windows.problems(self.folder), [])

    def test_a_missing_file_is_named(self):
        (self.folder / "bridge/bin.mjs").unlink()
        self.assertEqual(smoke_windows.problems(self.folder), ["bridge/bin.mjs is missing"])

    def test_a_missing_web_client_is_named(self):
        (self.folder / "web/dist/index.html").unlink()
        self.assertEqual(
            smoke_windows.problems(self.folder), ["web/dist/index.html is missing"]
        )

    def test_a_program_that_needs_the_visual_c_runtime_fails(self):
        (self.folder / "tern.exe").write_bytes(
            b"MZ\0VCRUNTIME140_1.dll\0MSVCP140.dll\0"
        )
        self.assertEqual(
            smoke_windows.problems(self.folder),
            [
                "tern.exe needs msvcp140.dll, vcruntime140_1.dll, which a clean PC does not have"
            ],
        )


class WebClient(unittest.TestCase):
    PAGE = b'<script type="module" src="/assets/index-abcd1234.js"></script>'
    SCRIPT = "/assets/index-abcd1234.js"

    def check(self, answers, encodings=("gzip", "br"), compress=gzip.compress):
        """Checks a server that answers each path with its type and body, compressed as one of
        `encodings` where that is asked for, and others with 404."""

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                content_type, body = answers.get(self.path, ("text/plain", b""))
                self.send_response(200 if self.path in answers else 404)
                self.send_header("Content-Type", content_type)
                asked = self.headers["Accept-Encoding"]
                if asked in encodings:
                    body = compress(body)
                    self.send_header("Content-Encoding", asked)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *_):
                pass

        server = HTTPServer(("127.0.0.1", 0), Handler)
        self.addCleanup(server.server_close)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.shutdown)
        listening = smoke_windows.LISTENING
        # The log of an earlier start names a port nobody listens on any more.
        smoke_windows.check_web(f"{listening}1\n{listening}{server.server_port}\nready\n")

    def test_a_page_whose_script_loads_passes(self):
        self.check({
            "/": ("text/html; charset=utf-8", self.PAGE),
            self.SCRIPT: ("text/javascript; charset=utf-8", b"start();"),
        })

    def test_the_message_of_a_server_without_the_client_fails(self):
        with self.assertRaisesRegex(RuntimeError, "/ answered text/plain"):
            self.check({"/": ("text/plain; charset=utf-8", b"This build has no web client.")})

    def test_a_page_without_a_script_fails(self):
        with self.assertRaisesRegex(RuntimeError, "names no script"):
            self.check({"/": ("text/html", b"<title>tern</title>")})

    def test_a_script_that_is_missing_or_empty_fails(self):
        page = {"/": ("text/html", self.PAGE)}
        with self.assertRaisesRegex(OSError, "404"):
            self.check(page)
        with self.assertRaisesRegex(RuntimeError, "is empty"):
            self.check(page | {self.SCRIPT: ("text/javascript", b"")})

    def test_a_script_that_is_not_compressed_or_is_another_one_fails(self):
        answers = {
            "/": ("text/html", self.PAGE),
            self.SCRIPT: ("text/javascript", b"start();"),
        }
        for encodings, missing in ((("br",), "gzip"), (("gzip",), "br")):
            with self.subTest(missing=missing), self.assertRaisesRegex(
                RuntimeError, f"came as None, where {missing} was asked for"
            ):
                self.check(answers, encodings)
        with self.assertRaisesRegex(RuntimeError, "another file in gzip"):
            self.check(answers, compress=lambda _: gzip.compress(b"older();"))

    def test_a_log_without_an_address_fails(self):
        for log in ("", "starting\n", "2027-01-02 starting\n"):
            with self.subTest(log=log), self.assertRaisesRegex(RuntimeError, "names no address"):
                smoke_windows.check_web(log)


if __name__ == "__main__":
    unittest.main()
