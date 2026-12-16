#!/usr/bin/env python3
"""Pure Cloudflare-style Code Mode runner for AgentDroid Mobile (Zero MCP, Zero ADB).

Instead of MCP servers or multi-tool schemas, AI agents (Claude Code, Antigravity,
Codex, Cursor) execute one compact Python snippet against the typed `phone` SDK
over the phone's Wi-Fi PhoneBridgeServer.
"""

from __future__ import annotations

import argparse
import contextlib
import io
import json
import os
from pathlib import Path
import re
import sys
import time
from typing import Any
import urllib.error
import urllib.request

PAIR_FILE = Path.home() / ".agentdroid_bridge.json"

SDK_CHEATSHEET = """AgentDroid Code Mode (`phone` SDK — Zero MCP, Zero ADB):
  phone.apps(refresh=False)        # List all installed apps [{name, packageName}] (cached)
  phone.launch(app_or_pkg)         # Open app by name ('Google Maps', 'WhatsApp') or package
  phone.dump()                     # Compact interactive-only, viewport-only UI diff
  phone.click(sel, expect='')      # Click #idx, #res_id, text, or spatial (btn:below:Label)
  phone.fill(sel, text, expect='') # Focus + set text on input
  phone.scroll(dir='down')         # Scroll 'down' or 'up'
  phone.scroll_to(sel)             # Scroll until selector is visible
  phone.capture(regex, sel='')     # Extract regex group from node or screen
  phone.exists(text)               # Case-insensitive check against latest screen diff
  phone.wait_for(text, timeout=5)  # Event-driven on-device wait until text appears
  phone.wait_any(opts, timeout=5)  # Wait until any of ['A', 'B'] or 'A|B' appears
  phone.wait_gone(text, timeout=5) # Wait until text disappears from screen
  phone.back() / phone.home()      # System navigation
  phone.dismiss()                  # Auto-dismiss system permission/ANR dialogs
  phone.hide_keyboard()            # Hide soft keyboard
  phone.tap(x, y) / tap_pct(x, y)  # Coordinate or percentage tap
  phone.wait(seconds=0.5)          # Pause briefly
  phone.act([{"type": ...}, ...])  # Send raw action batch in 1 HTTP round-trip
"""


class Phone:
    """Typed Code Mode SDK talking directly to PhoneBridgeServer over Wi-Fi."""

    def __init__(self, base_url: str, token: str, timeout: float = 20.0) -> None:
        self.base_url = base_url.rstrip("/")
        self.token = token.strip()
        self.timeout = timeout
        self._last_obs = ""
        self._apps_cache: list[dict[str, str]] | None = None

    def _request(self, method: str, path: str, payload: dict[str, Any] | None = None) -> dict[str, Any]:
        data = None if payload is None else json.dumps(payload).encode("utf-8")
        req = urllib.request.Request(
            f"{self.base_url}{path}",
            data=data,
            method=method,
            headers={
                "Authorization": f"Bearer {self.token}",
                "Content-Type": "application/json",
            },
        )
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                return json.loads(resp.read().decode("utf-8"))
        except urllib.error.HTTPError as exc:
            body = exc.read().decode("utf-8", errors="replace")
            raise RuntimeError(f"PhoneBridge HTTP {exc.code}: {body}") from exc

    def apps(self, refresh: bool = False) -> list[dict[str, str]]:
        if refresh or self._apps_cache is None:
            path = "/apps?refresh=1" if refresh else "/apps"
            res = self._request("GET", path)
            self._apps_cache = list(res.get("apps") or [])
        return self._apps_cache

    def dump(self) -> dict[str, Any]:
        res = self._request("GET", "/dump")
        self._last_obs = str(res.get("formatted") or "")
        return res

    def wait_for(self, text: str, timeout: float = 5.0) -> dict[str, Any]:
        del timeout
        return self._one({"type": "wait_for", "selector": text})

    def wait_any(self, patterns: str | list[str], timeout: float = 5.0) -> str:
        del timeout
        joined = "|".join(patterns) if isinstance(patterns, list) else str(patterns)
        out = self._one({"type": "wait_any", "selector": joined})
        return str(out.get("capturedValue") or "")

    def wait_gone(self, text: str, timeout: float = 5.0) -> dict[str, Any]:
        del timeout
        return self._one({"type": "wait_gone", "selector": text})

    def exists(self, text: str) -> bool:
        if not self._last_obs:
            self.dump()
        return text.lower() in self._last_obs.lower()

    def act(self, actions: list[dict[str, Any]]) -> dict[str, Any]:
        res = self._request("POST", "/act", {"actions": actions})
        if res.get("diffText"):
            self._last_obs = str(res["diffText"])
        return res

    def _one(self, action: dict[str, Any]) -> dict[str, Any]:
        res = self.act([action])
        outcomes = res.get("outcomes") or []
        first = outcomes[0] if outcomes else {}
        if not res.get("ok"):
            raise RuntimeError(first.get("error") or f"Action failed: {action}")
        return first

    def click(self, selector: str, expect: str = "") -> dict[str, Any]:
        return self._one({"type": "click", "selector": selector, "expect": expect})

    def fill(self, selector: str, text: str, expect: str = "") -> dict[str, Any]:
        return self._one({"type": "fill", "selector": selector, "text": text, "expect": expect})

    def tap(self, x: float, y: float) -> dict[str, Any]:
        return self._one({"type": "tap", "x": float(x), "y": float(y)})

    def tap_pct(self, x_pct: float, y_pct: float) -> dict[str, Any]:
        return self._one({"type": "tap_pct", "xPct": float(x_pct), "yPct": float(y_pct)})

    def scroll(self, direction: str = "down") -> dict[str, Any]:
        return self._one({"type": "scroll", "direction": direction})

    def scroll_to(self, selector: str) -> dict[str, Any]:
        return self._one({"type": "scroll_to", "selector": selector})

    def capture(self, pattern: str, selector: str = "") -> str:
        out = self._one({"type": "capture", "pattern": pattern, "selector": selector})
        return str(out.get("capturedValue") or "")

    def launch(self, app_or_package: str) -> dict[str, Any]:
        return self._one({"type": "launch", "selector": app_or_package})

    def back(self) -> dict[str, Any]:
        return self._one({"type": "back"})

    def home(self) -> dict[str, Any]:
        return self._one({"type": "home"})

    def dismiss(self) -> dict[str, Any]:
        return self._one({"type": "dismiss"})

    def hide_keyboard(self) -> dict[str, Any]:
        return self._one({"type": "hide_keyboard"})

    def wait(self, seconds: float = 0.5) -> dict[str, Any]:
        time.sleep(max(0.0, float(seconds)))
        return {"ok": True}


def run_codemode(phone: Phone, code: str) -> dict[str, Any]:
    """Execute a Python Code Mode snippet against `phone` and return compact JSON."""
    indented = "\n".join(f"    {line}" for line in (code or "pass").splitlines())
    wrapped = f"def __agentdroid_code__(phone):\n{indented}\n"
    ns: dict[str, Any] = {"re": re, "json": json, "time": time}
    stdout_buf = io.StringIO()
    try:
        exec(compile(wrapped, "<codemode>", "exec"), ns, ns)  # noqa: S102
        with contextlib.redirect_stdout(stdout_buf):
            result = ns["__agentdroid_code__"](phone)
        return {"ok": True, "result": result, "logs": stdout_buf.getvalue()}
    except Exception as exc:
        return {"ok": False, "error": f"{type(exc).__name__}: {exc}", "logs": stdout_buf.getvalue()}


def resolve_connection(url: str | None, token: str | None, pair_file: Path = PAIR_FILE) -> tuple[str, str]:
    u = (url or os.environ.get("AGENTDROID_URL") or "").strip()
    t = (token or os.environ.get("AGENTDROID_TOKEN") or "").strip()
    if (not u or not t) and pair_file.is_file():
        saved = json.loads(pair_file.read_text(encoding="utf-8"))
        u = u or str(saved.get("url") or "").strip()
        t = t or str(saved.get("token") or "").strip()
    if not u or not t:
        raise SystemExit("Not paired. Run: python3 bridge/codemode.py pair <URL> <TOKEN>")
    return u, t


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="AgentDroid Code Mode CLI (Zero MCP, Zero ADB)")
    sub = parser.add_subparsers(dest="cmd")

    pair_p = sub.add_parser("pair", help="Save phone Wi-Fi URL and token locally")
    pair_p.add_argument("url")
    pair_p.add_argument("token")

    sub.add_parser("sdk", help="Print the typed `phone` SDK cheatsheet")

    run_p = sub.add_parser("run", help="Execute a Code Mode Python snippet")
    run_p.add_argument("-c", "--code", default=None, help="Inline Python snippet (reads stdin if omitted)")
    run_p.add_argument("--url", default=None)
    run_p.add_argument("--token", default=None)

    args = parser.parse_args(argv)
    if args.cmd == "sdk":
        print(SDK_CHEATSHEET)
        return 0
    if args.cmd == "pair":
        PAIR_FILE.write_text(json.dumps({"url": args.url.strip(), "token": args.token.strip()}), encoding="utf-8")
        print(json.dumps({"ok": True, "paired": args.url.strip()}))
        return 0
    if args.cmd == "run":
        code = args.code if args.code is not None else sys.stdin.read()
        u, t = resolve_connection(args.url, args.token)
        out = run_codemode(Phone(u, t), code)
        print(json.dumps(out, default=str))
        return 0 if out.get("ok") else 1

    parser.print_help()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
