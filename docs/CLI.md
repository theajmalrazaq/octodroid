# Octodroid CLI Reference

Reference for the `octodroid` Rust CLI. Octodroid gives any AI agent (Claude Code, Codex, Antigravity, Cursor) a single fast shell tool (`octodroid do`) to drive a real Android phone through the Octodroid Android app's `AccessibilityService` bridge. There are no built-in LLM keys, no SSE streaming loops, no MCP tool bloat, and no hardcoded app recipes.

## Commands

```bash
octodroid [--device <name>] <command> # Target a specific paired device
octodroid pair <URL> <TOKEN> [--name <name>] [--adb <serial>] [--default]
                                      # Save phone profile to ~/.octodroid_bridge.json
octodroid devices [list|use <name>|remove <name>|status]
                                      # Manage multiple paired phones
octodroid tokens [list | create <label> [--app <pkg>]... [--scope pkg1,pkg2] | revoke <id> | rotate]
                                      # Per-device pairing tokens
octodroid scope [show | set <pkg> [<pkg>...] | clear]
                                      # On-device app allowlist
octodroid audit [--since <seq>] [--limit <n>]
                                      # Read the on-device bridge audit log (JSON)
octodroid adb <devices|install|uninstall|grant|clear|push|pull|logcat|forward|setup>
                                      # Optional ADB helpers for setup/debugging
octodroid do [--batch] [--max-actions N] [--timeout-ms N] <code | ->
                                      # Run short OctoScript/actions and return compact screen in one call
octodroid snapshot [--grid] [--som] [--tier2] [path]
                                      # Atomic UI tree + JPEG screenshot in one round trip (default /tmp/octodroid_snapshot.jpg)
octodroid status                      # Health, started state, and mode (alias: health)
octodroid daemon [status|stop]        # Manage local keep-alive connection daemon
octodroid apps [--refresh]            # List installed apps (JSON: name, packageName)
octodroid dump                        # Compact current-viewport screen tree
octodroid ui [--json] [--tier2]       # Full A11y tree (--tier2: on-device OCR + optional detector)
octodroid screenshot [--grid] [--som] [path]
                                      # Lazy JPEG (--grid: 0-1000 coords, --som: #id boxes)
octodroid ocr                         # Screenshot + host Tesseract OCR
octodroid unlock                      # Hide working overlay / release touch lock
octodroid canvas [--out path] [--no-screenshot]
                                      # Canvas/game-state template nodes, normalized centers, grid screenshot
octodroid canvas pixel <x>,<y>        # Probe pixel color at normalized 0-1000 coordinate
octodroid canvas region [key] [--rect x,y,w,h]
                                      # Baseline/diff a screen region
octodroid watch [--kind text|selector|package] [--max-events N] [--timeout-ms N]
                [--cooldown-ms N] [--background] <query>
                                      # Register on-device watcher; wait for a UI event
octodroid watch --list [--since N]    # List watchers and recent events
octodroid watch --cancel [id]         # Cancel one watcher (or all)
octodroid watch --rules               # List built-in interruption rules
octodroid watch --enable <rule>       # Enable an interruption rule
octodroid watch --disable <rule>      # Disable an interruption rule
octodroid sdk                         # Print the built-in CLI cheatsheet
```

## Executing actions (`octodroid do`)

```text
octodroid do [--batch] [--max-actions N] [--timeout-ms N] <code | ->
```

- Runs 1–5 complete OctoScript steps against the phone in one call (pass `-` to read from stdin).
- Resolves string targets (`click("Display")`, `long_click("...")`, `fill("Search", "wifi")`, `scroll_to("About", "down")`) at runtime against the live screen so agents skip unnecessary `dump` → `find` → `click` turns.
- Returns `{ok, error, failedStatement, logs, actions, observations, elapsedMs, screen}` in the same response.
- Each action log entry includes a structured `code` (`ok`, `not_found`, `timeout`, `scroll_failed`, `security_blocked`, `device_error`, or `skipped` in batch mode).
- Fails fast with a `20000 ms` default deadline (`--timeout-ms N` to override, clamped `50..=300000`) and aborts after 2 consecutive failed actions (handled single failures like `if (!click("A")) { click("B"); }` reset the counter on success).
- After `launch` / `open_url` or on failure, returns the full compact screen; after normal in-app actions, returns the compact diff.
- On scroll failure, returns `scroll_failed reason=<no_scrollable_node|end_of_list|no_change|gesture_failed> hint="..." visible=[...]` with up to 20 visible labels.
- `--batch` groups consecutive standalone actions into one `/act` request.

### OctoScript

Builtins:

- `ui()` / `observe()` → `{package, width, height, count, nodes:[{index,label,desc,id,class,clickable,editable,scrollable,focused,checked,x,y}]}`
- `find(text)` / `find_all(text)`
- `click(label_or_index)`, `long_click(label_or_index)`, `fill(label_or_index, text)`
- `scroll("up"|"down")`, `scroll_to(label, "up"|"down"?)`, `tap(x,y)`, `tap_pct(x,y)`, `drag(x1,y1,x2,y2,ms?)`, `swipe(...)`
- `launch(app)`, `open_url(url)`, `press("back"|"home"|"recents"|"enter"|"hide_keyboard")`
- `wait(ms)`, `wait_for_text(text, timeoutMs?)`, `ask_human(reason)`, `log(value)`, `complete(success, message)`
- `lower`, `upper`, `contains`, `len`

Language: `let`/`const`, assignments, `++`/`--`, `if`/`else`, `for`, `for...of`, `for...in`, `while`, `break`/`continue`, `return`, template strings `` `${expr}` ``, arrays/indexing, `.length`/`.push`/`.includes`/`.indexOf`/`.slice`/`.join`/`.toLowerCase`/`.trim`, arithmetic/comparison/logical operators, ternary. No closures/arrow functions. Loops are capped at `MAX_LOOP_ITERS = 200`.

## Security and safety

All bridge routes require `Authorization: Bearer <pairing-token>`. Security administration routes require the primary token.

```bash
octodroid tokens list
octodroid tokens create laptop --app com.android.settings --app com.android.chrome
octodroid tokens rotate
octodroid scope show
octodroid scope set com.android.settings com.android.chrome
octodroid audit --since 0 --limit 50
```

- **SafetyGate:** payment/purchase/checkout, send/publish/submit, install/uninstall/update actions; clicks in payment/banking apps; coordinate taps or Enter in messaging apps; `.apk`/`mailto:`/`sms:` URLs; store/installer launches require on-phone **Deny / Allow** confirmation. Timeout denies.
- **App scope:** device-wide allowlist intersected with per-token allowed packages; enforced on actions and screen-reading endpoints.
- **Rate limits:** per-token request, action, and failed-auth limits return HTTP `429` with `Retry-After`.
- **Audit log:** in-memory ring plus optional JSONL; raw tokens/secrets are never logged.

## Canvas and vision fallback

When the accessibility tree is sparse or empty, `/nodes?tier2=1` merges:

1. Accessibility tree nodes (`source: "tree"`).
2. OCR text blocks from ML Kit (`source: "ocr"`, `confidence: 0.85`).
3. Detector boxes from the optional ONNX icon detector, gradient visual boxes, or templates (`source: "detector"` with confidence).

Synthetic nodes overlapping a real tree node above IoU 0.5 are dropped. `octodroid snapshot [--grid] [--som] [--tier2] [path]` fetches the UI tree and JPEG screenshot in one round trip; `octodroid canvas` and `octodroid ui --tier2` inspect the merged view; `octodroid screenshot --grid --som` produces standalone annotated captures.

## On-device watchers

```bash
octodroid watch "Wi-Fi"
octodroid watch --kind package com.android.settings
octodroid watch --background "Done"
octodroid watch --list
octodroid watch --cancel
octodroid watch --rules
```

## Environment variables

| Variable | Purpose |
|---|---|
| `OCTODROID_URL` / `OCTODROID_TOKEN` | Connection override without a saved profile |
| `OCTODROID_CONFIG` | Override bridge config path |
| `OCTODROID_DEVICE` | Default named device profile |
| `OCTODROID_TIMEOUT_SECS` | CLI HTTP timeout (default 300) |
