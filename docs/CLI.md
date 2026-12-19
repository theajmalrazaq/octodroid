# Octodroid CLI Reference

Detailed command, selector, and step-script reference for the `octodroid` Rust CLI. For the high-level overview, see [README](../README.md).

## Commands

```bash
octodroid [--device <name>] <command> # Target a specific paired device (or set OCTODROID_DEVICE)
octodroid pair <URL> <TOKEN> [--name <name>] [--adb <serial>] [--default]
                                      # Save phone profile to ~/.octodroid_bridge.json
octodroid devices [list|use <name>|remove <name>|status]
                                      # Manage and health-check multiple paired phones
octodroid status                      # Health, started state, and mode (alias: health)
octodroid daemon [status|stop]        # Manage the local keep-alive connection daemon
octodroid apps [--refresh]            # List installed apps (JSON: name, packageName)
octodroid dump                        # Compact current-viewport screen tree
octodroid ui [--json] [--tier2]       # Full A11y tree (--tier2: on-device OCR + optional CNN model)
octodroid find [--role btn|edit|any] [--limit N] <text>
                                      # Rank fuzzy element candidates
octodroid screenshot [--grid] [--som] [path]
                                      # Lazy JPEG (--grid: 0-1000 coords, --som: #id boxes)
octodroid ocr                         # Screenshot + Tesseract OCR
octodroid unlock                      # Hide working overlay / release touch lock
octodroid do [--fast] [--compact] [--verbose] [--recover] <step1> [<step2> ...]
octodroid adb <devices|install|uninstall|grant|clear|push|pull|logcat|forward|setup>
                                      # Optional ADB helpers (APK install, pm grant/clear, setup)
octodroid test <suite.json> [--devices d1,d2|--all-devices] [--junit out.xml] [--html out.html] [--artifacts-dir dir] [--recover]
                                      # Run QA suite with assertions & reports
octodroid sdk                         # Print the built-in CLI cheatsheet
```

### `do` flags

- `--fast` — skip intermediate diffs and settles inside the batch; the final action still gets a full diff. Best for keypads, forms, and deterministic sequences.
- `--compact` — return only `{"ok", "captured", "error", "diffText"}` plus diagnostics/recoveries when relevant.
- `--verbose` — keep per-action diffs in the outcome list.
- `--recover` — on a failed `click`/`fill`/`wait_for`/`smart_*`, re-observe, dismiss common system dialogs, scroll, fuzzy-resolve the selector, and retry once.

Example compact output:

```json
{
  "ok": true,
  "captured": ["87%"],
  "error": null,
  "diffText": "pkg=com.android.settings diff (+2 ~1 -0 =8)\n[#9] TextView 'Battery' [clickable]"
}
```

## Step DSL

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

## Selectors

Selectors resolve against the current snapshot (`ui`/`dump` node ids are 1-based):

- `#12` — node id from the current tree
- `#res_id` / `id:res_id` — resource-id (suffix or full)
- `exact:Text` — exact label or content-description, case-insensitive
- `btn:Text` / `button:Text` — clickable/button nodes only
- `edit:Text` / `input:Text` — editable/input nodes only
- `text:Text` — any node
- `below:Label`, `above:Label`, `left-of:Label`, `right-of:Label`, `near:Label` — nearest matching node spatially; combine with a role prefix, e.g. `edit:below:Email`, `btn:right-of:Total`
- Bare `Text` — exact label/desc match first, then interactive substring, then any substring

`ui`/`dump` output is intentionally compact:

```text
pkg=com.android.settings screen=1080x2400 nodes=12 truncated=0
  [#4] TextView 'Search settings' #search_action_bar_title [clickable] @540,261 norm(500,109)
  [#9] TextView 'Battery' [clickable] @540,910 norm(500,379)
```

`ui` adds normalized 0-1000 coordinates; `ui --json` adds exact bounds. `dump` matches the snapshot used by `do`, so its `#ids` are safe to use immediately.

`--tier2` uses on-device OCR plus an optional CNN icon detector. The OmniParser `icon_detect` model is AGPL-3.0 and is not bundled; install it with `mobile/scripts/fetch-icon-detect.sh` if you want CNN icons. Without it, `ui --json` reports `cnnStatus: "not_installed"` and OCR still works.

## Smart steps and recovery

- `smart_click:`, `smart_fill:`, and `smart_wait:` rank candidates by fuzzy text similarity and auto-scroll (2 screens by default).
- Optional prefixes: `btn:`, `edit:`, `exact:`. Leading imperative verbs (`click`, `tap`, `press`, `select`) are ignored.
- `octodroid find --role btn|edit|any [--limit N] <query>` previews ranked candidates without acting.
- `--recover` retries recoverable failures once after dismissing common system dialogs, re-observing, scrolling, and fuzzy-matching.
- If recovery still fails, inspect `candidates`/`diagnostics`, run `octodroid ui`, and choose a concrete selector or coordinate.

## Environment variables

| Variable | Default | Purpose |
|---|---|---|
| `OCTODROID_URL` / `OCTODROID_TOKEN` | — | Connection overrides; otherwise `~/.octodroid_bridge.json` |
| `OCTODROID_TIMEOUT_SECS` | `300` | HTTP/daemon client timeout |
| `OCTODROID_DAEMON_SOCKET` | runtime dir | Override daemon Unix socket path |
| `OCTODROID_SMART_SCROLLS` | `2` | Auto-scroll attempts for smart steps |
| `OCTODROID_RECOVER_SCROLLS` | `4` | Scroll attempts during recovery |
| `OCTODROID_SMART_WAIT_MS` | `5000` | Smart wait timeout |

## Recipes

```bash
# Known flow — launch, wait, click, fill, submit
octodroid do --compact --recover \
  "launch:Settings" \
  "wait_for:Search settings" \
  "click:#search_action_bar_title" \
  "fill:#search_action_bar_title=wifi" \
  "press_enter" \
  "wait_for:Wi-Fi"

# Unseen form — spatial and fuzzy selectors
octodroid do --compact --recover \
  "open_url:https://example.com/form" \
  "fill:edit:below:Email=me@example.com" \
  "fill:edit:below:Password=secret" \
  "click:btn:Sign in" \
  "wait_any:Dashboard|Welcome|Invalid"

# Discover before acting
octodroid ui
octodroid find --role btn --limit 5 "optimize storage"
octodroid do --compact --recover "smart_click:optimize storage" "smart_wait:Storage"

# Extract a value
octodroid do --compact "launch:Settings" "wait_for:Battery" "click:Battery" "capture:Battery=([0-9]+%)"

# Human-in-the-loop (blocks until the user taps Resume on the phone)
octodroid do --compact "hitl:Complete the 2FA prompt on the phone"
```

## Troubleshooting

| Symptom | Fix |
|---|---|
| `Press Start in Octodroid to allow control` | Open the Octodroid app and tap **Start** |
| `Unauthorized` | Re-pair with the current token: `octodroid pair <URL> <TOKEN>` |
| Phone unreachable | Confirm phone and laptop are on the same Wi-Fi, or use Public mode for an HTTPS tunnel |
| `Accessibility service not enabled` | Enable Octodroid under Android Accessibility settings |
| `find` or `ui` fails on an old APK | Rebuild/install the latest APK so the structured `/nodes` endpoint exists |
| `tesseract` missing during `ocr` | Install `tesseract-ocr` on the laptop |
| Need to hand the phone back | Run `octodroid unlock`, then tap **Start** in the app before resuming agent control |
