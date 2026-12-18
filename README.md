# Octodroid

**Zero-ADB, Zero-MCP Android Automation with a Native Rust CLI + On-Device Accessibility Kernel.**

Octodroid gives any AI coding agent a single shell command — `octodroid` — to see and control a real Android phone over Wi-Fi or a public HTTPS tunnel. No MCP server, no Python bridge, no USB cable, no ADB by default.

- **On-device hands & eyes (`mobile/`):** A lightweight Kotlin Android app running an in-process `AccessibilityService` kernel, event-driven settle and dynamic waits (`wait_for`, `wait_any`, `wait_gone`), structural UI diffs, fuzzy selector resolution, optional on-device OCR/CNN (`--tier2`), and a soft edge-glow working overlay with an animated octopus badge.
- **Native Rust CLI (`cli/` → `octodroid`):** A native Rust binary for Linux/macOS that any agent (OpenCode, Claude Code, Codex, Antigravity, Cursor) invokes directly. It transparently auto-starts a per-user keep-alive daemon (secured under `$XDG_RUNTIME_DIR/octodroid/` or `~/.cache/octodroid/`) so every call reuses one persistent HTTP(S) connection to the phone.

---

## Quick Start

### 1. Install the Android app

- Download `octodroid-mobile.apk` from [GitHub Releases](https://github.com/theajmalrazaq/octodroid/releases) and install it on your Android device.
- Open **Octodroid**, enable the **Accessibility service** *(on Android 13+, tap `⋮ → Allow restricted settings` in App Info first)*.
- Pick a connection mode: **Wi-Fi** (same LAN, default port `18999`), **Public** (Pinggy HTTPS tunnel, works across networks), or **USB** (requires `adb forward tcp:18999 tcp:18999`).
- Tap **Start**, then **Copy pair command**.

### 2. Install & pair the Rust CLI

```bash
cargo install --path cli
octodroid pair http://<PHONE_IP>:18999 <TOKEN>   # or paste the copied pair command
octodroid status
```

Pairing is saved to `~/.octodroid_bridge.json` (or pass `AGENTDROID_URL` and `AGENTDROID_TOKEN` via the environment). The CLI automatically starts the keep-alive daemon on first use; manage it with `octodroid daemon status` and `octodroid daemon stop`.

### 3. Drive the phone

```bash
octodroid apps
octodroid dump
octodroid do --compact --recover \
  "launch:Settings" \
  "wait_for:Search settings" \
  "click:#search_action_bar_title" \
  "fill:#search_action_bar_title=wifi" \
  "press_enter" \
  "wait_for:Wi-Fi"
```

---

## Agent Skill

A ready-to-use agent skill lives at [`skills/octodroid/SKILL.md`](skills/octodroid/SKILL.md). Install it for your agents:

```bash
mkdir -p ~/.agents/skills/octodroid
cp skills/octodroid/SKILL.md ~/.agents/skills/octodroid/SKILL.md
```

Use your agent's skills directory: `~/.agents/skills` for OpenCode, `~/.claude/skills` for Claude Code, `~/.codex/skills` for Codex. If you previously installed the old `agentdroid` skill, overwrite it with this file — it replaces the retired `mobile_codemode` instructions with the current `octodroid` CLI.

Agents should load that skill (or follow the rules below) and use the `octodroid` CLI as their only phone interface.

### Core agent loop

1. **Observe:** `octodroid dump` for the compact current viewport tree, or `octodroid ui` / `octodroid ui --json` for full bounds and normalized 0–1000 coordinates. Use `octodroid apps --refresh` to discover package names.
2. **Act:** send 2–5 obvious steps in one `octodroid do --compact --recover ...` call. Add `--fast` for keypads, forms, and deterministic sequences; add `--verbose` only when debugging.
3. **Verify:** read `diffText` from the `do` result, or add `wait_for:`, `wait_any:`, `wait_gone:`, or `capture:` steps. Never assume a tap worked.
4. **Recover:** if a step fails, inspect `candidates`/diagnostics, run `octodroid ui` or `octodroid find`, then retry with a concrete selector or a coordinate gesture.
5. **Hand off:** for CAPTCHA, 2FA, login, payment, or manual steps, use `hitl:<reason>`. The phone unlocks touch and waits for the user to tap **Resume**.

### Agent rules for using Octodroid well

- **Use the CLI directly.** Do not read Octodroid source, ping the phone, start ADB, or probe transport first. Run `octodroid status` once if unsure whether pairing works.
- **Do not take screenshots for normal UI reading.** Use `dump`, `ui`, `find`, and `capture`. Use `screenshot --grid` / `--som` or `ocr` only for visual, canvas, game, or image-heavy screens where the accessibility tree is empty or insufficient.
- **Prefer stable selectors from the tree** (`#id`, `id:res_id`, `#res_id`, `exact:Text`, `btn:Text`, `edit:Text`) over coordinates. Use spatial selectors (`edit:below:Email`, `btn:right-of:Total`, `above:`, `left-of:`, `near:`) for unseen forms and duplicate labels.
- **Use smart steps for unseen screens.** `smart_click:`, `smart_fill:`, and `smart_wait:` resolve fuzzy text, auto-scroll, and return helpful diagnostics when ambiguous. `octodroid find` previews ranked candidates without acting.
- **Keep context small.** Prefer `--compact`, batch steps, parse JSON with `jq`, and avoid repeated full dumps. `octodroid find` and `capture:` are cheaper than dumping a whole tree when you only need one element or value.
- **Never start a new-app task with `back`.** Use `launch:<app_or_pkg>` or `open_url:<url>`. Use `back` only to close a dialog/keyboard or leave a wrong screen.
- **Hand the phone back cleanly.** `octodroid unlock` hides the working overlay and touch lock; bridge control pauses until **Start** is pressed again.

---

## Unseen Screens: Structured UI, Fuzzy Intents & Bounded Recovery

For screens you have not scripted (new apps, WebViews, canvas UI), use the structured endpoints and intent steps:

```bash
# Full tree with ids, bounds, normalized 0-1000 coords; --json for machines
octodroid ui
octodroid ui --json

# Ranked fuzzy element candidates on the laptop (no action dispatched)
octodroid find --role btn --limit 5 "optimize storage"
octodroid find --role edit "search settings"

# Intent steps inside do: resolve fuzzy text, auto-scroll, fill edit-first
octodroid do --compact --recover "launch:Settings" "smart_click:optimize storage" "smart_wait:Storage"
octodroid do --compact --recover "launch:Settings" "smart_click:Storage" "smart_fill:search settings=wifi"

# Bounded recovery: on a failed click/fill/wait_for, re-observe, dismiss dialogs,
# scroll, fuzzy-resolve the selector, and retry once
octodroid do --compact --recover "launch:Settings" "click:Storage" "click:Optimize now"
```

- `smart_click:` / `smart_fill:` / `smart_wait:` accept optional `btn:`, `edit:`, `exact:`, and imperative verbs (`click ...`). Failures include top candidates and scores in diagnostics.
- Tuning env vars: `OCTODROID_SMART_SCROLLS` (default 2), `OCTODROID_RECOVER_SCROLLS` (default 4), `OCTODROID_SMART_WAIT_MS` (default 5000), `OCTODROID_TIMEOUT_SECS` (default 300).
- `ui`, `find`, `smart_*`, and recovery use the structured `GET /nodes` endpoint in the mobile bridge; older APKs automatically fall back to parsing `/dump`. Rebuild/install the APK to get exact bounds for every node.

---

## CLI Reference

```bash
octodroid pair <URL> <TOKEN>          # Save phone URL & token to ~/.octodroid_bridge.json
octodroid status                      # Health, started state, and mode (alias: health)
octodroid daemon [status|stop]        # Manage the local keep-alive connection daemon
octodroid apps [--refresh]            # List installed apps (JSON: name, packageName)
octodroid dump                        # Compact current-viewport screen tree
octodroid ui [--json] [--tier2]       # Full A11y tree (--tier2 forces OCR + CNN)
octodroid find [--role btn|edit|any] [--limit N] <text>
                                      # Rank fuzzy element candidates
octodroid screenshot [--grid] [--som] [path]
                                      # Lazy JPEG (--grid: 0-1000 coords, --som: #id boxes)
octodroid ocr                         # Screenshot + Tesseract OCR -> [OCR #i] 'text' @x,y
octodroid unlock                      # Hide working overlay / release touch lock
octodroid do [--fast] [--compact] [--verbose] [--recover] <step1> [<step2> ...]
octodroid sdk                         # Print built-in CLI cheatsheet
```

### `do` flags and output

- `--fast` — skip intermediate diffs and settles inside the batch; the final action still gets a full diff. Best for keypads, forms, and deterministic multi-step sequences.
- `--compact` — return a short JSON object: `{"ok", "captured", "error", "diffText"}` (plus `candidates`/`recoveries` when relevant). Use this for agent calls.
- `--verbose` — keep per-action diffs in the outcome list for debugging.
- `--recover` — on a failed `click`/`fill`/`wait_for`/`smart_*`, re-observe, dismiss common system dialogs, scroll, fuzzy-resolve the selector, and retry once.

### Step DSL

| Step | Description |
|---|---|
| `launch:<app_or_pkg>` | Launch app by display name or package |
| `open_url:<https://...>` | Open URL directly in the phone browser |
| `click:<selector>` | Tap a node |
| `long_click:<selector>` | Long-press a node |
| `fill:<selector>=<text>` | Focus a node and set its text |
| `press_enter` | Submit focused input via IME Enter |
| `wait_for:<selector>` | Event-driven wait until visible |
| `wait_any:<a|b|c>` | Wait for any alternative; matched option returned in `captured` |
| `wait_gone:<selector>` | Wait until selector disappears |
| `scroll:down|up` | Scroll screen |
| `scroll_to:<selector>` | Scroll until selector appears |
| `capture:<regex>` / `capture:<selector>=<regex>` | Extract first regex match from screen/node text |
| `smart_click:<text>` | Fuzzy-resolve element, auto-scroll, click |
| `smart_fill:<field>=<text>` | Fuzzy-resolve input (edit-first), auto-scroll, fill |
| `smart_wait:<text>` | Wait until a fuzzy-matched element appears |
| `tap:<x>,<y>` / `tap_pct:<x>,<y>` | Coordinate tap (pixels or percent) |
| `drag:<x1>,<y1>;<x2>,<y2>[@ms]` / `drag_pct:...` | Multi-point drag gesture |
| `back`, `home`, `recents`, `dismiss`, `hide_keyboard` | System/overlay actions |
| `hitl:<reason>` / `wait_human:<reason>` | Release touch and wait for user input; overlay shows reason + **Resume** |

Bare strings passed to `octodroid do` default to `click:<string>`.

### Selectors

Selectors resolve against the current snapshot (`ui`/`dump` node ids are 1-based):

- `#12` — node id from the current tree
- `#res_id` / `id:res_id` — resource-id (suffix or full)
- `exact:Text` — exact label or content-description, case-insensitive
- `btn:Text` / `button:Text` — clickable/button nodes only
- `edit:Text` / `input:Text` — editable/input nodes only
- `text:Text` — any node
- `below:Label`, `above:Label`, `left-of:Label`, `right-of:Label`, `near:Label` — nearest matching node spatially; combine with role prefix, e.g. `edit:below:Email`, `btn:right-of:Total`
- Bare `Text` — exact label/desc match first, then interactive substring, then any substring

### Environment variables

- `AGENTDROID_URL` / `AGENTDROID_TOKEN` — connection overrides (otherwise `~/.octodroid_bridge.json`)
- `OCTODROID_TIMEOUT_SECS` — HTTP/daemon client timeout (default `300`)
- `OCTODROID_DAEMON_SOCKET` — override daemon Unix socket path
- `OCTODROID_SMART_SCROLLS` — auto-scroll attempts for smart steps (default `2`)
- `OCTODROID_RECOVER_SCROLLS` — scroll attempts during recovery (default `4`)
- `OCTODROID_SMART_WAIT_MS` — default smart wait timeout in ms (default `5000`)

---

## Recipes

```bash
# Fast keypad / form sequence (intermediate diffs skipped, final state returned)
octodroid do --fast --compact "launch:Calculator" "click:5" "click:+"

# Batch with recovery on unseen screens
octodroid do --compact --recover \
  "launch:Settings" \
  "smart_click:Battery" \
  "smart_wait:Battery" \
  "capture:Battery=([0-9]+%)"

# Spatial selectors for duplicate labels
octodroid do --compact \
  "fill:edit:below:Email=me@example.com" \
  "fill:edit:below:Password=secret" \
  "click:btn:Sign in"

# Human-in-the-loop (blocks until the user taps Resume on the phone overlay)
octodroid do --compact "hitl:Complete the 2FA prompt on the phone"
```

---

## Build & Test

- **Rust CLI:**
  ```bash
  cd cli && cargo test && cargo build --release
  ```
- **Android APK & unit tests** (JDK 17 + Android SDK 35 + Gradle 8.10+):
  ```bash
  cd mobile && gradle testDebugUnitTest assembleDebug
  ```
  CI builds and publishes `octodroid-mobile.apk` automatically via [`.github/workflows/android.yml`](.github/workflows/android.yml).
