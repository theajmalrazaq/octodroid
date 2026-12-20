# Octodroid

Octodroid gives any AI agent (**Claude Code**, **Codex**, **Antigravity**, **Cursor**) a single fast shell command (`octodroid do`) to control a real Android phone through a native Rust CLI and an on-device Android app using `AccessibilityService`. No built-in LLM API keys, no custom streaming loops, no MCP tool bloat, and no hardcoded replay scripts.

## What is this project?

- **One high-leverage command (`octodroid do`)** — runs 1–5 complete OctoScript steps on the phone, resolves labels (`click("Display")`, `fill("Search", "wifi")`, `scroll_to("About", "down")`) at runtime, and returns `{ok, error, failedStatement, logs, actions, screen}` in **one** call.
- **Native Rust CLI (`octodroid`)** — no Python runtime, Node server, or MCP server required; routes through a local keep-alive daemon.
- **On-device Android bridge** — reads the accessibility hierarchy and dispatches taps, text input, scrolling, and gestures directly through `AccessibilityService`.
- **Compact context & error hints** — compact screen after `launch`/`open_url` or failure, compact diff after normal in-app actions, and structured scroll failure reasons (`no_scrollable_node`, `end_of_list`, `no_change`, `gesture_failed`) with up to 20 visible labels and a hint line.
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

## Skills & open-source datasets

Octodroid uses the portable `SKILL.md` progressive-disclosure pattern — skills provide lightweight context for the LLM to reason with, **never** deterministic replay scripts or hardcoded per-app flows. Our minimal always-loaded skill lives at [skills/octodroid/SKILL.md](skills/octodroid/SKILL.md).

Open-source projects and datasets that inform Octodroid's skill format and mobile-agent evaluation:

- **[droidrun/skills](https://github.com/droidrun/skills)** — portable `SKILL.md` format for AI agents controlling Android/iOS devices.
- **[AndroidWorld](https://github.com/google-research/android_world)** (Google Research) — 116 parameterized tasks across 20 real Android apps with state-based verification.
- **[DroidTask / AutoDroid](https://github.com/MobileLLM/AutoDroid)** — 158 tasks across 13 popular apps with UI hierarchies and action sequences.
- **AndroidControl** — long-horizon Android trajectories with accessibility trees.
- **[Android in the Wild (AITW)](https://huggingface.co/datasets/leosltl/Android-in-the-Wild)** (Hugging Face) — ~715k human-demonstrated episodes across ~30k unique instructions (Android 10–13).

Architecture guided by mobile/GUI agent research: **AutoDroid-V2** and **CodeAct** (short code-as-action over chatty atomic tool calls), **Step-GUI / GUI-MCP** and **CoAct-1** (single high-leverage boundary over fragmented MCP tools), **BlinkAgent** (compact accessibility-tree observations to avoid prefill bloat), **MobileExplorer** (local runtime resolution with fast failure hints), and **V-Droid** (minimizing round-trips beats token streaming).

## Commands

```bash
octodroid pair <URL> <TOKEN>
octodroid devices [list|use <name>|remove <name>|status]
octodroid tokens [list | create <label> [--app <pkg>]... | revoke <id> | rotate]
octodroid scope [show | set <pkg>... | clear]
octodroid audit [--since <seq>] [--limit <n>]
octodroid adb <devices|install|uninstall|grant|clear|push|pull|logcat|forward|setup>
octodroid do [--batch] [--max-actions N] <code | ->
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

## Documentation & License

- [Quick Start & Build Guide](docs/QUICKSTART.md)
- [CLI Reference](docs/CLI.md)
- [Agent Skill](skills/octodroid/SKILL.md)
- **License:** Apache License 2.0 ([LICENSE](LICENSE), [NOTICE](NOTICE))
