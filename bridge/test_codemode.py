"""Tests for pure Cloudflare-style Code Mode runner (Zero MCP, Zero ADB)."""

from __future__ import annotations

from http.server import BaseHTTPRequestHandler, HTTPServer
import json
from pathlib import Path
import tempfile
import threading
import unittest

from bridge.codemode import Phone, resolve_connection, run_codemode


class _MockPhoneHandler(BaseHTTPRequestHandler):
    def log_message(self, format: str, *args: object) -> None:  # noqa: A002
        return

    def do_GET(self) -> None:  # noqa: N802
        if self.headers.get("Authorization") != "Bearer tok123":
            self.send_response(401)
            self.end_headers()
            return
        if self.path.startswith("/apps"):
            body = json.dumps({
                "ok": True,
                "apps": [
                    {"name": "Maps", "packageName": "com.google.android.apps.maps"},
                    {"name": "WhatsApp", "packageName": "com.whatsapp"},
                ],
            }).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if self.path == "/dump":
            body = json.dumps({
                "ok": True,
                "packageName": "com.google.android.apps.maps",
                "formatted": "pkg=com.google.android.apps.maps nodes=1\n[#1] TextView '3 hr 42 min'",
                "elementCount": 1,
            }).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    def do_POST(self) -> None:  # noqa: N802
        if self.headers.get("Authorization") != "Bearer tok123":
            self.send_response(401)
            self.end_headers()
            return
        length = int(self.headers.get("Content-Length") or 0)
        req = json.loads(self.rfile.read(length).decode("utf-8"))
        outcomes = [
            {
                "ok": True,
                "action": a["type"],
                "capturedValue": "3 hr 42 min" if a["type"] in ("capture", "wait_any") else None,
            }
            for a in req["actions"]
        ]
        body = json.dumps({"ok": True, "outcomes": outcomes, "diffText": "pkg=com.google.android.apps.maps unchanged=1"}).encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


class TestPureCodeMode(unittest.TestCase):
    def test_codemode_executes_against_phone_over_wifi(self) -> None:
        server = HTTPServer(("127.0.0.1", 0), _MockPhoneHandler)
        t = threading.Thread(target=server.serve_forever, daemon=True)
        t.start()
        try:
            phone = Phone(f"http://127.0.0.1:{server.server_port}", "tok123")
            out = run_codemode(
                phone,
                (
                    "apps = phone.apps()\n"
                    "phone.launch('Google Maps')\n"
                    "phone.wait_for('3 hr 42 min')\n"
                    "hit = phone.wait_any(['3 hr 42 min', 'No route'])\n"
                    "phone.wait_gone('Loading')\n"
                    "eta = phone.capture(r'([0-9]+ hr [0-9]+ min)')\n"
                    "return {'apps_count': len(apps), 'hit': hit, 'eta': eta}"
                ),
            )
            self.assertTrue(out["ok"], out)
            self.assertEqual(out["result"], {"apps_count": 2, "hit": "3 hr 42 min", "eta": "3 hr 42 min"})
        finally:
            server.shutdown()
            server.server_close()

    def test_pair_file_resolution(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            pf = Path(td) / "pair.json"
            pf.write_text(json.dumps({"url": "http://192.168.1.50:18888", "token": "abc"}), encoding="utf-8")
            u, t = resolve_connection(None, None, pair_file=pf)
            self.assertEqual(u, "http://192.168.1.50:18888")
            self.assertEqual(t, "abc")
