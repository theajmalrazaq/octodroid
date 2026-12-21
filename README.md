# Octodroid

Octodroid gives any AI agent (**Claude Code**, **Codex**, **Antigravity**, **Cursor**) a single fast shell command (`octodroid do`) to control a real Android phone through a native Rust CLI and an on-device Android app using `AccessibilityService`. No built-in LLM API keys, no custom streaming loops, no MCP tool bloat, and no hardcoded replay scripts.

## What is this project?

- **One high-leverage command (`octodroid do`)** — runs 1–5 complete OctoScript steps on the phone, resolves labels (`click("Display")`, `fill("Search", "wifi")`, `scroll_to("About", "down")`) at runtime, and returns `{ok, error, failedStatement, logs, actions, screen}` in **one** call.
- **Native Rust CLI (`octodroid`)** — no Python runtime, Node server, or MCP server required; routes through a local keep-alive daemon.
- **On-device Android bridge** — reads the accessibility hierarchy and dispatches taps, text input, scrolling, and gestures directly through `AccessibilityService`.
- **Compact context & error hints** — compact screen after `launch`/`open_url` or failure, compact diff after normal in-app actions, structured action codes (`ok`, `not_found`, `timeout`, `scroll_failed`, `security_blocked`, `device_error`, `skipped`), fail-fast limits (`--timeout-ms`, default 20 s; abort after 2 consecutive failed actions), and scroll failure reasons (`no_scrollable_node`, `end_of_list`, `no_change`, `gesture_failed`) with up to 20 visible labels and a hint line.
- **Atomic snapshot (`octodroid snapshot`)** — fetches the accessibility tree and optional JPEG screenshot (`--grid`, `--som`, `--tier2`) in a single HTTP round trip (`GET /snapshot`).
- **OctoScript (no closures)** — `let`/`const`, `if`/`else`, `for`, `for...of`, `for...in`, `while`, `break`/`continue`, template strings `` `${expr}` ``, arrays/strings (`.length`, `.push`, `.includes`, `.indexOf`, `.slice`, `.join`, `.toLowerCase`, `.trim`), `MAX_LOOP_ITERS = 200`, and clear unsupported-syntax errors with examples.
- **Vision fallback** — on-device ML Kit OCR and optional ONNX detector/visual boxes are merged into `/nodes?tier2=1`, tagged with `source` and `confidence`, with IoU > 0.5 duplicate filtering.
- **Security controls** — pairing tokens, constant-time auth, app allowlists (global + per-token), rate limits, audit log, and on-phone **Deny / Allow** SafetyGate confirmations for payment, send/publish, install, and other risky actions.
- **Free and open source (Apache 2.0)** — works with physical phones, emulators, or hosted Android instances over Wi-Fi, USB port forwarding, or an optional HTTPS tunnel.

## How it works

1. **Agent invokes `octodroid do`** — Claude Code, Codex, or Antigravity sends 1–5 complete OctoScript steps using the tiny [SKILL.md](skills/octodroid/SKILL.md).
2. **Runtime target resolution** — `click("Display")` and `scroll_to("About", "down")` resolve against the live screen on the phone, avoiding extra `dump` → `find` → `click` explore turns.
3. **On-device execution** — `/act` runs with `SafetyGate`, app scope, rate limits, and audit logging. `--batch` groups consecutive standalone actions into one `/act` request.
4. **Compact screen response** — returns `{ok, error, failedStatement, logs, actions, screen}` in the same call (no separate `dump` required).
5. **Hand off** — `ask_human(reason)` pauses for manual steps; risky actions wait for on-phone confirmation.

## Agent Skill

Octodroid ships one tiny, universal [SKILL.md](skills/octodroid/SKILL.md) (~45 lines covering search, lists, forms, dialogs, and sparse/canvas UI patterns) so any AI agent can drive any Android app with zero per-app files and zero context bloat.

## Commands

```bash
octodroid pair <URL> <TOKEN>
octodroid devices [list|use <name>|remove <name>|status]
octodroid tokens [list | create <label> [--app <pkg>]... | revoke <id> | rotate]
octodroid scope [show | set <pkg>... | clear]
octodroid audit [--since <seq>] [--limit <n>]
octodroid adb <devices|install|uninstall|grant|clear|push|pull|logcat|forward|setup>
octodroid do [--batch] [--max-actions N] [--timeout-ms N] <code | ->
octodroid snapshot [--grid] [--som] [--tier2] [path]
octodroid status | apps | dump | ui [--json] [--tier2] | screenshot [--grid] [--som] [path]
octodroid ocr | unlock | canvas | canvas pixel | canvas region | watch | daemon
octodroid sdk
```

See [CLI Reference](docs/CLI.md) for details.

## Security and safety

Every bridge request requires a per-device pairing token (`Authorization: Bearer ...`). `octodroid tokens` manages scoped tokens, rotation, and revocation; `octodroid scope` sets the device-wide app allowlist (intersected with per-token allowlists); `octodroid audit` reads the on-device audit log. Requests and action batches are rate-limited, and auth failures are logged.

Risky actions are never silently executed: the on-device `SafetyGate` asks the human on the phone with a **Deny / Allow** overlay before clicking payment/purchase/checkout, send/post/publish/submit, or install/update/uninstall controls; before clicks in payment/banking apps; before coordinate taps or Enter in messaging apps; before `.apk`, `mailto:`, or `sms:` URLs; and before launching an app store/installer. Confirmation times out to deny after ~120 seconds. Ordinary navigation, search, and typing are not gated.

## Vision fallback and games

For sparse/empty accessibility trees, `/nodes?tier2=1` merges real tree nodes with ML Kit OCR blocks and optional detector boxes. OCR nodes use `source: "ocr"`, confidence `0.85`; detector/template nodes use `source: "detector"` with confidence. Synthetic nodes overlapping a real tree node above IoU 0.5 are dropped, and unchanged frames reuse cached results. OCR and detection run concurrently.

The ONNX `icon_detect` model is Microsoft OmniParser's `icon_detect` (**AGPL-3.0**) and is **not bundled**. `mobile/scripts/fetch-icon-detect.sh` downloads it only if you opt in. Without it, tier-2 still runs on-device OCR and reports CNN status as `not_installed`. See [NOTICE](NOTICE).

## Acknowledgements

- [google/artemis](https://github.com/google/artemis) (Apache-2.0) — ideas and techniques adapted into Octodroid's Android helper and CLI: API 33+ batched node prefetch (`FLAG_PREFETCH_DESCENDANTS_HYBRID`), visibility and viewport-bounds clipping, recursion depth cap, `TYPE_WINDOW_STATE_CHANGED` package caching to reduce Binder stalls, atomic `/snapshot` (tree + screenshot in one round trip), and structured action error codes.

## Documentation & License

- [Quick Start & Build Guide](docs/QUICKSTART.md)
- [CLI Reference](docs/CLI.md)
- [Agent Skill](skills/octodroid/SKILL.md)
- **License:** Apache License 2.0 ([LICENSE](LICENSE), [NOTICE](NOTICE))
