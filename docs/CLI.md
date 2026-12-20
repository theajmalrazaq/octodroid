# Octodroid CLI Reference

Reference for the `octodroid` Rust CLI. Octodroid drives a real Android phone through the Octodroid Android app's `AccessibilityService` bridge. The task loop is live and LLM-driven only: no replay, no compiled skills, no Maestro/flow runner, no deterministic step scripts.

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
octodroid task [--model name] [--llm-url url] [--max-steps N] [--vision] [--timing] [--batch]
               [--keep-observations N] [--keep-exchanges N]
               [--actions-per-block N] [--observations-per-block N] <goal...>
                                      # Live LLM Code Mode loop; always SSE streaming
octodroid tasks [list | show <id> | trajectory <id> | stop <id> | send <id> <message...>]
                                      # Persisted tasks/trajectories under ~/.octodroid_tasks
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

## Task loop (`octodroid task`)

The task loop is always live LLM execution:

```text
observe phone → stream SSE Code Mode program → run safe statements early → run buffered actions → compact screen diff result → repeat
```

- Every turn requests `stream: true` from the OpenAI-compatible endpoint and parses SSE `data:` events with `serde_json`.
- Streamed OctoScript is split into complete top-level statements with lookahead for `}` / `else`.
- Side-effect-free statements (`ui`/`observe`, `find`/`find_all`, `wait`, `wait_for_text`, `scroll`, `log`) execute as they arrive.
- Device actions (`click`, `long_click`, `fill`, `tap`, `tap_pct`, `drag`, `swipe`, `launch`, `open_url`, `press`, `ask_human`, etc.) are buffered until the full block arrives, then executed in order.
- A script error or failed check stops reading the stream, closes the request, and returns partial code plus the error to the model.
- There is no saved-skill lookup, no skill compilation, and no deterministic replay.

### Flags

- `--model <name>` / `--llm-url <url>` — override LLM settings from environment.
- `--max-steps N` — maximum model turns (default 50).
- `--vision` — attach a JPEG screenshot to each observation.
- `--timing` — print per-step phase timings and a summary table (stderr), including `observe_ms`, `act_http_ms`, `settle_ms`, `diff_ms`, `llm_ms`, `total_ms`, `tokens_in`, `tokens_out`, `est_prompt_tokens`, `actions`, `act_requests`.
- `--batch` — group consecutive standalone actions into one `/act` request; the phone stops on the first failure and returns `failedIndex`.
- `--keep-observations N` — recent full observations kept in history (default 2).
- `--keep-exchanges N` — recent assistant/tool exchanges kept in history (default 4).
- `--actions-per-block N` — actions allowed in one `run_code` block (default 20).
- `--observations-per-block N` — observations allowed in one `run_code` block (default 40).

### Observations and context

- First observation: compact indexed tree (60-node cap, 60-char labels, no coordinates, empty non-interactive nodes skipped, repeated identical siblings collapsed as `... x N`, modal/dialog screens reduced to that subtree).
- Later observations: compact `format_diff` output (`added/removed/changed/unchanged`, `+`/`-`/`~` lines, package + count); falls back to the full compact tree when more than 60% of nodes changed.
- History pruning replaces older observations with `[older screen omitted]` and keeps a one-line `Earlier steps:` log of dropped tool exchanges.
- Synthetic vision nodes are tagged with source and confidence, e.g. `[ocr 0.85]` or `[detector 0.85]`.
- `est_prompt_tokens` is estimated as request characters / 4 and printed per turn with `--timing`.

### OctoScript

Builtins:

- `ui()` / `observe()` → `{package, width, height, count, nodes:[{index,label,desc,id,class,clickable,editable,scrollable,focused,checked,x,y}]}`
- `find(text)` / `find_all(text)`
- `click(index)`, `long_click(index)`, `fill(index, text)`
- `tap(x,y)`, `tap_pct(x,y)`, `drag(x1,y1,x2,y2,ms?)`, `scroll("up"|"down")`, `swipe(...)`
- `launch(app)`, `open_url(url)`, `press("back"|"home"|"recents"|"enter"|"hide_keyboard")`
- `wait(ms)`, `wait_for_text(text, timeoutMs?)`, `ask_human(reason)`, `log(value)`, `complete(success, message)`
- `lower`, `upper`, `contains`, `len`

Language: `let`/`const`, assignments, `++`/`--`, `if`/`else`, `for`, `while`, `break`/`continue`, `return`, arrays/indexing/`.length`, arithmetic/comparison/logical operators, ternary.

### Persistence

`~/.octodroid_tasks/<task-id>.json` (override `OCTODROID_TASKS_DIR`) stores config, status, message/error, steps/actions, timing, usage, and trajectory events (`task_started`, `observation`, `model_response`, `code_action`, `code_result`, `complete`, ...).

`tasks stop <id>` writes a cancel marker checked before each turn. `tasks send <id> "message"` queues steering text injected before the next turn.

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

Synthetic nodes overlapping a real tree node above IoU 0.5 are dropped. OCR and detection run concurrently, and results are cached by frame hash to skip unchanged frames. The ONNX `icon_detect` model is AGPL-3.0 and stays opt-in via `mobile/scripts/fetch-icon-detect.sh`; it is not bundled.

`octodroid canvas` and `octodroid ui --tier2` inspect the merged view; `octodroid screenshot --grid --som` produces annotated captures.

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
| `OCTODROID_TASKS_DIR` | Task JSON/trajectory directory |
| `OCTODROID_LLM_KEY` / `OPENAI_API_KEY` | LLM API key for `task` |
| `OCTODROID_LLM_URL` / `OPENAI_BASE_URL` | OpenAI-compatible base URL |
| `OCTODROID_LLM_MODEL` / `OPENAI_MODEL` | Model name |
| `OCTODROID_TIMEOUT_SECS` | CLI HTTP timeout (default 300) |

## Recipes

```bash
# Open-ended live LLM task
octodroid task "Open Settings, search for About phone, and report the Android version"

# Inspect a running/finished task
octodroid tasks list
octodroid tasks show <task-id>
octodroid tasks trajectory <task-id>

# Pure screen inspection
octodroid ui --json
octodroid ui --tier2
octodroid dump
octodroid screenshot --grid --som /tmp/screen.jpg

# Canvas/game style screen
octodroid canvas --out /tmp/canvas.jpg
octodroid canvas pixel 500,500
```
