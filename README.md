# Octodroid

Octodroid controls a real Android phone from the shell through a native Rust CLI (`octodroid`) and an on-device Android app using `AccessibilityService`. Its agent loop is live LLM-driven Code Mode with SSE streaming: the model reads the current phone screen and decides every step. There is no replay, no compiled skill system, no Maestro/flow runner, and no deterministic step scripting.

## What is this project?

- **Native Rust CLI (`octodroid`)** — no Python runtime, Node server, or MCP server required.
- **On-device Android bridge** — reads the accessibility hierarchy and dispatches taps, text input, scrolling, and gestures directly through `AccessibilityService`.
- **Live streaming LLM agent (`octodroid task`)** — every turn requests SSE `stream: true` from an OpenAI-compatible model, parses streamed OctoScript, runs side-effect-free statements early, buffers device actions until the block is complete, and returns compact screen diffs + logs + errors to the model.
- **Compact context** — 60-node observation cap, 60-char labels, no coordinates in the model text, modal subtree filtering, repeated-node collapse, compact diffs with a large-change fallback, bounded history pruning, and `chars / 4` prompt-token estimates in `--timing`.
- **Device speed controls** — `--batch` groups consecutive actions into one `/act` request; short event-driven settle defaults; per-request settle overrides; frame-hash cache for tier-2 vision.
- **Vision fallback** — on-device ML Kit OCR and optional ONNX detector/visual boxes are merged into `/nodes?tier2=1`, tagged with `source` and `confidence`, with IoU > 0.5 duplicate filtering.
- **Security controls** — pairing tokens, constant-time auth, app allowlists (global + per-token), rate limits, audit log, and on-phone **Deny / Allow** SafetyGate confirmations for payment, send/publish, install, and other risky actions.
- **Works with physical phones, emulators, or hosted Android instances** over Wi-Fi, USB port forwarding, or an optional public HTTPS tunnel.
- **Free and open source (Apache 2.0)** — no per-action fee or hosted service.

## How it works

1. **Observe** — the Android app reads the active accessibility tree (with tier-2 OCR/detector fallback for sparse/canvas screens). The CLI fetches a compact indexed tree via `/nodes`.
2. **Stream** — `octodroid task` sends the compact history + task goal to the model with `stream: true`.
3. **Execute** — `StatementSplitter` finds complete OctoScript statements as SSE code arrives. Safe statements (`ui`, `find`, `wait`, `wait_for_text`, `scroll`, `log`) run immediately; actions are buffered until the full block is parsed, then executed through `/act` with SafetyGate, scope, rate limits, and audit checks.
4. **Return compact result** — the CLI observes the updated screen once, sends a compact diff, `log()` output, action/observation counts, and any failure statement/error back to the model.
5. **Repeat** — loop until `complete(...)`, max steps, cancellation, action budget, or error.
6. **Hand off** — `ask_human` pauses inside OctoScript for manual steps; risky actions wait for on-phone confirmation.

**Key design choice:** normal UI steps use the accessibility tree rather than screenshots. When the tree is sparse or empty (games, canvas, some WebViews), tier-2 OCR/detector nodes are merged and tagged so the model knows they are less reliable.

## Commands

```bash
octodroid pair <URL> <TOKEN>
octodroid devices [list|use <name>|remove <name>|status]
octodroid tokens [list | create <label> [--app <pkg>]... | revoke <id> | rotate]
octodroid scope [show | set <pkg>... | clear]
octodroid audit [--since <seq>] [--limit <n>]
octodroid adb <devices|install|uninstall|grant|clear|push|pull|logcat|forward|setup>
octodroid task [--model name] [--llm-url url] [--max-steps N] [--vision] [--timing] [--batch] <goal...>
octodroid tasks [list | show <id> | trajectory <id> | stop <id> | send <id> <msg...>]
octodroid status | apps | dump | ui [--json] [--tier2] | screenshot [--grid] [--som] [path]
octodroid ocr | unlock | canvas | canvas pixel | canvas region | watch | daemon
octodroid sdk
```

Task flags: `--keep-observations N`, `--keep-exchanges N`, `--actions-per-block N`, `--observations-per-block N`. See [CLI Reference](docs/CLI.md) for details.

## Security and safety

Every bridge request requires a per-device pairing token (`Authorization: Bearer ...`). `octodroid tokens` manages scoped tokens, rotation, and revocation; `octodroid scope` sets the device-wide app allowlist (intersected with per-token allowlists); `octodroid audit` reads the on-device audit log. Requests and action batches are rate-limited, and auth failures are logged.

Risky actions are never silently executed: the on-device `SafetyGate` asks the human on the phone with a **Deny / Allow** overlay before clicking payment/purchase/checkout, send/post/publish/submit, or install/update/uninstall controls; before clicks in payment/banking apps; before coordinate taps or Enter in messaging apps; before `.apk`, `mailto:`, or `sms:` URLs; and before launching an app store/installer. Confirmation times out to deny after ~120 seconds. Ordinary navigation, search, and typing are not gated.

```bash
octodroid tokens list
octodroid tokens create laptop --app com.android.settings --app com.android.chrome
octodroid tokens rotate
octodroid scope set com.android.settings com.android.chrome
octodroid audit --since 0 --limit 50
```

## Vision fallback and games

For sparse/empty accessibility trees, `/nodes?tier2=1` merges real tree nodes with ML Kit OCR blocks and optional detector boxes. OCR nodes use `source: "ocr"`, confidence `0.85`; detector/template nodes use `source: "detector"` with confidence. Synthetic nodes overlapping a real tree node above IoU 0.5 are dropped, and unchanged frames reuse cached results. OCR and detection run concurrently.

The ONNX `icon_detect` model is Microsoft OmniParser's `icon_detect` (**AGPL-3.0**) and is **not bundled**. `mobile/scripts/fetch-icon-detect.sh` downloads it only if you opt in. Without it, tier-2 still runs on-device OCR and reports CNN status as `not_installed`. See [NOTICE](NOTICE).

## Documentation & License

- [Quick Start & Build Guide](docs/QUICKSTART.md)
- [CLI Reference](docs/CLI.md)
- [Agent Skill](skills/octodroid/SKILL.md)
- **License:** Apache License 2.0 ([LICENSE](LICENSE), [NOTICE](NOTICE))
