# Octodroid CLI Reference

Detailed command, selector, and step-script reference for the `octodroid` Rust CLI. For the high-level overview, see [README](../README.md).

## Commands

```bash
octodroid [--device <name>] <command> # Target a specific paired device (or set OCTODROID_DEVICE)
octodroid pair <URL> <TOKEN> [--name <name>] [--adb <serial>] [--default]
                                      # Save phone profile to ~/.octodroid_bridge.json
octodroid devices [list|use <name>|remove <name>|status]
                                      # Manage and health-check multiple paired phones
octodroid tokens [list | create <label> [--app <pkg>]... [--scope pkg1,pkg2] | revoke <id> | rotate]
                                      # Per-device pairing tokens: create scoped, revoke, rotate
octodroid scope [show | set <pkg> [<pkg>...] | clear]
                                      # On-device app allowlist for automation
octodroid audit [--since <seq>] [--limit <n>]
                                      # Read the on-device bridge audit log (JSON)
octodroid bench [--tasks file.json] [--label name] [--format json|table|markdown] [--save report.json] [--compare baseline.json] [--agent-cmd <cmd>] [--list]
                                      # Fixed-task benchmark runner
octodroid task [--model name] [--llm-url url] [--max-steps N] [--vision]
               [--no-replay] [--replay-only] [--no-compile] <goal...>
                                      # LLM Code Mode loop: each model turn runs an OctoScript program of UI actions; tries replay first
octodroid tasks [list | show <id> | trajectory <id> | stop <id> | send <id> <message...>]
                                      # Persisted tasks/trajectories under ~/.octodroid_tasks (OCTODROID_TASKS_DIR)
octodroid status                      # Health, started state, and mode (alias: health)
octodroid daemon [status|stop]        # Manage the local keep-alive connection daemon
octodroid apps [--refresh]            # List installed apps (JSON: name, packageName)
octodroid dump                        # Compact current-viewport screen tree
octodroid ui [--json] [--tier2]       # Full A11y tree (--tier2: on-device OCR + optional CNN model)
octodroid screenshot [--grid] [--som] [path]
                                      # Lazy JPEG (--grid: 0-1000 coords, --som: #id boxes)
octodroid ocr                         # Screenshot + Tesseract OCR
octodroid unlock                      # Hide working overlay / release touch lock
octodroid canvas [--out path] [--no-screenshot]
                                      # Canvas/game-mode nodes, normalized centers, grid screenshot
octodroid learn [--limit N] [--reset] # Inspect or reset the learned UI state table
octodroid learn --name-state <id> <name>
octodroid learn --bind <from> <action> <to>
octodroid learn --current [--action <action>]
octodroid learn --app <pkg> --crop <name> --rect x,y,w,h [--pixels]
octodroid learn --list-templates | --delete-template <name> [--app <pkg>]
octodroid compile <name> [--app <pkg>] [--out path] [--observe] [--param name=default]... -- <step>...
                                      # Compile linear steps into a versioned skill (params + fingerprints + weighted locators)
octodroid replay <skill|path> [--app <pkg>] [--version N] [--param k=v]...
                [--strict-state] [--fast] [--verbose] [--no-auto-dismiss] [--fallback-cmd <cmd>]
                                      # Deterministic replay without an LLM; bounded fallback hands back completed steps
octodroid skills [list | show <name> | delete <name>] [--app <pkg>]
                                      # Inspect skill versions, failure stats, and >50% failure flags
octodroid export <skill|path> [--format maestro] [--version N] [--out file]
                                      # Export a compiled flow to Maestro-style YAML
octodroid import <maestro.yaml> [--format maestro] [--name <skill>] [--app <pkg>] [--out file]
                                      # Import a Maestro YAML flow into a versioned Octodroid skill
octodroid flow <flow.yaml> [--param k=v]... [--heal [--model name] [--llm-url url]]
               [--fallback-cmd <cmd>] [--out file | --update] [--save-skill] [--dry-run]
                                      # Run a Maestro YAML flow natively with guarded replay + verified step healing
octodroid watch [--kind text|selector|package] [--max-events N] [--timeout-ms N] [--cooldown-ms N] [--background] <query>
                                      # Register an on-device watcher; wait for a UI event (or return id with --background)
octodroid watch --list [--since N]    # List watchers and recent events
octodroid watch --cancel [id]         # Cancel one watcher (or all)
octodroid watch --rules               # List built-in interruption rules (permission/crash/rate-us/update/ad)
octodroid watch --enable <rule>       # Enable an interruption rule
octodroid watch --disable <rule>      # Disable an interruption rule
octodroid do [--fast] [--compact] [--verbose] [--learn]
             [--on-unexpected dismiss|stop|ask] [--until-surprise]
             <step1> [<step2> ...]
octodroid adb <devices|install|uninstall|grant|clear|push|pull|logcat|forward|setup>
                                      # Optional ADB helpers (APK install, pm grant/clear, setup)
octodroid test <suite.json> [--devices d1,d2|--all-devices] [--junit out.xml] [--html out.html] [--artifacts-dir dir]
               [--no-heal] [--heal [--model name] [--llm-url url]] [--fallback-cmd <cmd>] [--update-flows]
                                      # Run QA suite (skill/Maestro flow replay cases 0-LLM + assertions) with JUnit/HTML reports
octodroid bench [--tasks file.json] [--label name] [--format json|table|markdown]
                [--save report.json] [--compare baseline.json] [--agent-cmd <cmd>]
                [--fast] [--until-surprise] [--on-unexpected stop|dismiss|ask] [--list]
                                      # Fixed-task benchmarks: LLM calls, tokens, steps, wall/LLM wait/device time, success + diff
octodroid sdk                         # Print the built-in CLI cheatsheet
```

### `do` flags

- `--fast` — skip intermediate diffs and settles inside the batch; the final action still gets a full diff. Best for keypads, forms, and deterministic sequences.
- `--compact` — return only `{"ok", "captured", "error", "diffText"}` plus diagnostics/recoveries when relevant.
- `--verbose` — keep per-action diffs in the outcome list.
- `--on-unexpected dismiss|stop|ask` — what to do when a guarded plan hits an unexpected dialog, failed action, or failed postcondition. `stop` (default) ends immediately with the diff; `dismiss` clicks a safe system-dialog button and retries (bounded); `ask` triggers `hitl:` and waits for the user, then retries. Re-checking a failed postcondition never replays the preceding action.
- `--until-surprise` — check for unexpected system/permission dialogs before each statement and stop (or apply `--on-unexpected`) on the first surprise instead of running the next step blindly.
- `--learn` — best-effort recording of observed screen states and action transitions into `~/.octodroid_state_table.json` (override with `OCTODROID_STATE_TABLE`). Simple batched steps are executed one at a time so each step gets its own before/after transition.
- Guarded plan responses include `checkpoints` (per-step ok/expect/detail/diff), `variables` (from `extract`), and `surprises` (unexpected states/interventions).

Example compact output:

```json
{
  "ok": true,
  "captured": ["87%"],
  "error": null,
  "diffText": "pkg=com.android.settings diff (+2 ~1 -0 =8)\n[#9] TextView 'Battery' [clickable]"
}
```

## Security and safety

All bridge routes (including `/health`, `/act`, `/unlock`, and the security admin routes) require `Authorization: Bearer <pairing-token>`. The app migrates an existing single token into a primary pairing token, and supports additional per-device tokens with independent scopes.

```bash
octodroid tokens list                 # public metadata only; never prints secrets
octodroid tokens create laptop --app com.android.settings --app com.android.chrome
octodroid tokens rotate               # rotate the token in use and update ~/.octodroid_bridge.json
octodroid tokens revoke tok-3         # revoke a non-primary token
octodroid scope show                  # show the device-wide app allowlist
octodroid scope set com.android.settings com.android.chrome
octodroid scope clear                 # unrestricted
octodroid audit --since 0 --limit 50  # recent audit entries + lastSeq
```

- **Pairing tokens:** `tokens create` prints the new secret once and stores token metadata; `tokens rotate` revokes the old token and returns a new secret, and the CLI saves it to the paired device profile (config file permissions are `0600` on Unix). If you use `OCTODROID_URL`/`OCTODROID_TOKEN`, update `OCTODROID_TOKEN` to the returned secret. Security administration (`GET/POST/DELETE /tokens`, `POST /scope`, `GET /audit`) requires the primary token; a non-primary token can only rotate itself. Tokens are compared in constant time, using SHA-256 + `MessageDigest.isEqual`.
- **SafetyGate:** click-like actions whose selector/text indicates payment (`Pay`, `Buy`, `Checkout`, currency prices), sending/publishing (`Send`, `Post`, `Submit`), or installing (`Install`, `Uninstall`, `Update` in a store/installer); clicks inside payment/banking packages; coordinate taps or `press_enter` in messaging packages; `.apk`/`mailto:`/`sms:` URLs; and launching an installer/store package require confirmation on the phone. A **Deny / Allow** overlay appears, touch stays blocked, and the prompt times out to deny after ~120 seconds. Denied actions fail with `security_blocked`, `settledBy: "security_blocked"`, and audit status `safety_denied`; ordinary `fill` and search clicks are not blocked.
- **App scope:** the effective allowlist is the intersection of the device-wide scope and a token's own `allowedPackages` (an empty list at either level adds no restriction). Scope is checked before each action against the resolved `launch` package, the browser package for `open_url`, or the active package otherwise, and also gates screen-reading endpoints (`/nodes`, `/dump`, `/screenshot`, `/pixel`, `/region`) when the active package is outside the allowlist (`403` + audit status `scope_blocked`). Out-of-scope actions fail with `scope_blocked` and are audited.
- **Rate limits:** per-token request limit (600/min), action limit (120 actions/min, checked for the whole batch), and failed-auth limit (20/min). Exceeding a limit returns HTTP `429` with `Retry-After`.
- **Audit log:** in-memory ring buffer plus optional JSONL at `filesDir/audit.jsonl`, recording `seq`, `ts`, `tokenId`, `tokenLabel`, `method`, `path`, `action`, `selector`, `status`, `detail`. Raw tokens and secrets are never logged. The CLI `audit` command reads `GET /audit?since=<seq>&limit=<n>`.
- **Verification note:** these components have JVM unit tests (`SecurityTest.kt`) and Rust CLI tests, but live-device verification of the Allow/Deny overlay, tunnel/local auth, rotation, rate limits, and scope enforcement has not been run in this environment; treat device-level behavior as unverified until exercised on a real phone.

## LLM-driven Code Mode agent loop (`task`, `tasks`)

For open-ended or unfamiliar screens, let an OpenAI-compatible chat model drive the phone in **Code Mode**: each turn it writes a small JavaScript-like OctoScript program that can observe the UI, loop, branch and execute many actions in one model round trip.

```bash
export OCTODROID_LLM_KEY=...                  # or OPENAI_API_KEY; never pass keys on the command line
export OCTODROID_LLM_MODEL=gpt-4o-mini        # or pass --model
export OCTODROID_LLM_URL=https://api.openai.com/v1   # any OpenAI-compatible chat-completions base URL

octodroid task "Open Settings, search for About phone, and report the Android version"
octodroid task --vision --max-steps 20 "Play one move in the game"
octodroid tasks show <task-id>
octodroid tasks trajectory <task-id>
octodroid tasks stop <task-id>
octodroid tasks send <task-id> "actually search for Wi-Fi instead"
```

- **How it works:** each turn fetches a fresh indexed tree and sends the goal + that tree (+ gridded screenshot when `--vision`) to the model with tool `run_code {code}` (and `complete`). The interpreter executes the returned OctoScript program against the phone:
  ```js
  launch("Settings");
  let idx = find("Search settings");
  if (idx >= 0) click(idx);
  if (wait_for_text("About phone", 4000)) {
    let nodes = ui().nodes;
    complete(true, "found " + nodes.length + " nodes");
  }
  ```
  Actions refresh the tree automatically before the next `ui()`/`find()`/index action. Model turns are counted in `steps`; executed device actions are counted in `actions`; the loop stops on `complete(success, message)` inside code, max steps (default 50), cancellation, action budget, or error. No fuzzy selectors or spatial heuristics are used; indices come from the latest observation, and canvas/visual nodes (`OCR`, `VisualBox`, `Template`) click by observed center coordinates.
- **OctoScript language:** `let`/`const`, `=`, `+=`, `-=`, `++`, `--`, `if`/`else`, `for (let i = 0; i < n; i++)`, `while`, `break`/`continue`, `return`, arrays/indexing/`.length`, property access, `+ - * / %`, `== != < <= > >= && || !`, ternary `?:`, string `+`.
- **Builtins:** `ui()`/`observe()` → `{package,width,height,count,nodes:[{index,label,desc,id,class,clickable,editable,scrollable,focused,checked,x,y}]}` (refreshes); `find(text)` → first matching index or `-1`; `find_all(text)`; `click(index)`, `long_click(index)`, `fill(index,text)`, `tap(x,y)`, `tap_pct(x,y)`, `drag(x1,y1,x2,y2,ms?)`, `scroll("up"|"down")`, `swipe(...)`, `launch(app)`, `open_url(url)`, `press("back"|"home"|"recents"|"enter"|"hide_keyboard")` → bool; `wait(ms)`, `wait_for_text(text, timeoutMs?)` → bool; `ask_human(reason)`; `log(value)`; `lower`, `upper`, `contains`, `len`; `complete(success,message)`. Limits per code block: ≤20 actions, ≤40 observations, bounded loop/eval ticks.
- **Persistence:** `~/.octodroid_tasks/<task-id>.json` (override `OCTODROID_TASKS_DIR`) holds config, status (`queued|running|completed|failed|cancelled`), message/error, steps and actions, timing (`wallMs`, `llmMs` for model-provider wait, `deviceMs = wallMs - llmMs`), skill name, usage (`requests`, `promptTokens`, `completionTokens`, `totalTokens`) and trajectory events (`observation`, `model_response`, `tool_result`, `code_result`, `code_action`, `replay_started`, `replay_result`, `skill_compiled`, `complete`, ...). `stop` writes a cancel marker checked before each model turn; `send` queues a steering message injected before the next model turn.
- **Agent → skill compile + replay-first:** when `octodroid task` completes successfully it compiles the executed actions into a versioned v2 skill under `OCTODROID_SKILLS_DIR` (default `~/.octodroid_skills`), keyed by task text + app package/screen class/orientation. Each action is recorded with a semantic step (`click:btn:Login`, `fill:id:...=value`, `launch:...`, `tap:...`) plus weighted locators (resource-id, text, index) from the live node snapshot. The next run with the same normalized goal tries `compile::replay_with_backend` first with **0 LLM calls**; if replay succeeds the task finishes as `completed` with `skill` set, and the LLM is never called. If replay fails, its failure is recorded and the Code Mode agent continues from the current screen with that context. Flags: `--no-replay` skips the saved skill, `--replay-only` exits non-zero if no skill replays successfully (no LLM fallback), `--no-compile` skips saving a skill after a successful agent run. Skill files use `formatVersion: 2` with `environment`, `taskText`, `origin`, `healPolicy`, `healHistory`, `assertions` and `stepStats`; v1 files still load.
- **Context/tokens:** the agent keeps the task goal plus only the most recent 2 UI observations/tool exchanges, caps observations at 60 nodes and strips coordinates from the text tree (Code Mode still gets full node fields via `ui()`), which keeps long tasks from resending the whole history every turn.
- **Agent integration:** agents call the CLI directly (`octodroid task`, `octodroid tasks`, `octodroid ui`, `octodroid do`), reading JSON output; no MCP server is required.
- **Deterministic tools remain:** `do` with exact indexed selectors, `compile`/`replay`, canvas templates/state table and `bench` still exist for scripted/repeatable/QA flows and are not used by the LLM task loop. Legacy fuzzy/spatial helpers (`smart_*`, `find`, spatial selectors, `--recover`) are deprecated, kept only for old scripts.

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
| `tap:<x>,<y>` / `tap_pct:<x>,<y>` | Coordinate tap (pixels or percent) |
| `drag:<x1>,<y1>;<x2>,<y2>[@ms]` / `drag_pct:...` | Multi-point drag gesture |
| `back`, `home`, `recents`, `dismiss`, `hide_keyboard` | System/overlay actions |
| `hitl:<reason>` / `wait_human:<reason>` | Release touch and wait for user input; overlay shows reason + **Resume** |

Bare strings passed to `octodroid do` default to `click:<string>`. Space-separated action syntax (`click:#3`, `fill:#4 hello`) is also accepted.

### Guarded scripts

Statements can carry postconditions, control flow, and extracted variables in one `do` call. Quote statements that contain spaces; unquoted keywords (`if ... then ...`, `repeat ... until ... max N`, `expect ...`) are reassembled too.

```bash
octodroid do --compact --until-surprise \
  "launch com.mail" \
  "click #3 expect visible:Email" \
  "extract:mail=([a-z]+@example\.com)" \
  "fill #4=$mail" \
  "if visible:btn:Skip then click:#5" \
  "repeat click:#6 until visible:Done max 8" \
  "click:#7 expect visible:Sent"
```

- `expect <condition>` after any step: checks the live `/nodes` tree and stops with the current diff if the condition is false.
- Conditions: `visible:<selector>`, `gone:<selector>`, `text:<substring>`, `pkg:<package>`, and `!<condition>` for negation. Selector syntax matches `click:` selectors.
- `if <condition> then <step>` — runs the step only when the condition holds; skipped branches are recorded in `checkpoints`.
- `repeat <step> until <condition> max <N>` — runs the step again until the condition holds; default max is 10, allowed range 1–1000. Reaching max stops cleanly with a `loop_limit` surprise.
- `extract:<name>=<regex>` — captures the first group (or whole match) from the current screen labels/descriptions into `$name` / `${name}`. Undefined variables are an error; invalid regexes are rejected before any action runs.
- `--on-unexpected` retries are bounded to two interventions per step.

Example guarded mismatch output:

```json
{"ok":false,"error":"Expected 'visible:Email' after click:btn:Login was not satisfied","checkpoints":[{"index":1,"step":"click:btn:Login","ok":false,"expect":"visible:Email","diff":"pkg=com.mail diff (+1 ~1 -1 =2)"}],"diffText":"pkg=com.mail diff (+1 ~1 -1 =2)","surprises":[{"kind":"expectation_failed","policy":"stop","resolved":false}]}
```

## Selectors

Selectors resolve against the current snapshot (`ui`/`dump` node ids are 1-based):

- `#12` — node id from the current tree (preferred for deterministic scripts; pair with a fresh `ui`/`dump` or compile/replay)
- `#res_id` / `id:res_id` — resource-id (suffix or full)
- `exact:Text` — exact label or content-description, case-insensitive
- `btn:Text` / `button:Text` — clickable/button nodes only
- `edit:Text` / `input:Text` — editable/input nodes only
- `text:Text` — any node

For unfamiliar or ambiguous screens use `octodroid task` instead of guessing selectors; the LLM loop picks an exact index from the fresh indexed tree.

`ui`/`dump` output is intentionally compact:

```text
pkg=com.android.settings screen=1080x2400 nodes=12 truncated=0
  [#4] TextView 'Search settings' #search_action_bar_title [clickable] @540,261 norm(500,109)
  [#9] TextView 'Battery' [clickable] @540,910 norm(500,379)
```

`ui` adds normalized 0-1000 coordinates; `ui --json` adds exact bounds. `dump` matches the snapshot used by `do`, so its `#ids` are safe to use immediately.

`--tier2` uses on-device OCR plus an optional CNN icon detector. The OmniParser `icon_detect` model is AGPL-3.0 and is not bundled; install it with `mobile/scripts/fetch-icon-detect.sh` if you want CNN icons. Without it, `ui --json` reports `cnnStatus: "not_installed"` and OCR still works.

## On-device watchers

Watchers live in the phone's `AccessibilityService` and match accessibility events as they arrive, so waiting does not require polling `/nodes`. Each rule has a query, kind (`text`, `selector`, or `package`), `maxEvents` (1–500), optional server-side `timeoutMs`, and a `cooldownMs` to suppress duplicate hits from the same screen.

```bash
# Wait for a text/event label to appear (default 30s timeout)
octodroid watch "Download complete"

# Register in the background, inspect/cancel later
octodroid watch --kind selector --max-events 5 --background "btn:Save"
octodroid watch --list --since 0
octodroid watch --cancel w1

# Wait for a package change (e.g. return from browser)
octodroid watch --kind package --timeout-ms 10000 com.android.settings
```

Bridge endpoints: `POST /watch`, `GET /watch?since=<seq>[&id=<id>]`, `GET /watch/events?since=<seq>`, `DELETE /watch[?id=<id>]`. Events include `seq`, `watcherId`, `timestampMs`, `packageName`, `eventType`, and `matchedText`.

### Interruption rules

Built-in interruption watchers handle common popups without an LLM turn: `permission_dialog`, `crash_dialog`, `rate_us_prompt`, `update_prompt`, and `ad_prompt`. Rules only click safe dismiss labels (for example `Don't allow`, `Not now`, `Close app`), never affirmative actions such as `Allow` or `Install`.

- Toggle them from the CLI: `octodroid watch --rules`, `octodroid watch --disable rate_us_prompt`, `octodroid watch --enable ad_prompt` (endpoints `GET/POST /watch/rules`).
- The phone applies enabled rules during `wait_for`, `wait_any`, `wait_gone`, and `scroll_to` loops and logs `auto-dismissed <rule>:<button>`.
- Rules match labels case-insensitively and ignore curly-vs-straight apostrophes (`Don’t allow` / `Don't allow`), and only click safe negative/neutral buttons (never `Allow`, `While using the app`, or `Only this time`). On Android 14+/15 the service declares `isAccessibilityTool="true"` so permission dialogs remain readable.
- Guarded `do` plans fetch the enabled rules and auto-dismiss a matching prompt before a statement, logging it in the `dismissed` array (preserved by `--compact`).
- `/health` reports `paused`, `needsHuman`, and `pausedReason` while a human handoff is waiting, so any agent harness can detect "paused, needs human". The Resume overlay stays available for CAPTCHA, 2FA, and login handoffs; payment, send/publish, and install actions are confirmed by the SafetyGate's Deny / Allow overlay instead.

## Canvas and game mode

`octodroid canvas` fetches `/nodes?tier2=1` (on-device OCR plus optional CNN icons), computes normalized 0–1000 centers for each node, saves a `--grid --som` screenshot (default `/tmp/octodroid_canvas.jpg`) and reports whether the accessibility tree looks sparse/canvas-like:

```bash
octodroid canvas --out /tmp/game.jpg
octodroid do --compact "tap_pct:500,820" "tap_pct:500,820"
```

The response includes `canvasMode`, `sparse`, `tier`, `cnnStatus`, `nodes[].normCenter`, `screenshotPath`, and a `hint`. It is a perception helper, not an action verb: use `tap_pct`/`drag_pct` with the returned centers.

### Canvas selectors and probes

- `img:<name>` — learned per-app grayscale template match (`Template` nodes). Use `click:img:play`, `wait_for:img:play`, or `expect visible:img:play`.
- `ocr:"text"` — on-device OCR text node (`OCR`). Use `click:ocr:"Play"`, `expect visible:ocr:"Game Over"`. Requires tier-2 OCR support on the phone.
- `px:<x>,<y>=<#RRGGBB>` — pixel color probe at normalized 0–1000 coordinates, usable as `if`/`expect`/`repeat until` condition, e.g. `if px:500,900=#00ff00 then click:img:play`. Backed by `GET /pixel?x=&y=`.
- `region:changed[:<key>]` — compares a coarse 16×16 luma grid of a normalized region between calls (`GET /region?key=&x=&y=&w=&h=`). The first call stores a baseline and returns `changed: false`; later calls return `true` when the region differs by more than ~2%. Keyed regions are independent; use `--rect` via `octodroid canvas region key --rect x,y,w,h` to inspect manually.

Guarded `do` flows preflight once and auto-enable tier-2 perception (`canvasMode: true`, `canvasAuto: true`) when the screen is sparse/opaque (few content nodes, SurfaceView/GL/canvas-like WebView), and always enable tier-2 when a step contains `img:`/`ocr:`.

### Teaching templates with `learn`

Crop a named element into the phone's per-app template store:

```bash
octodroid learn --app com.example.game --crop play --rect 420,780,160,90
octodroid learn --list-templates
octodroid do --compact "click:img:play"
```

`--rect x,y,w,h` is normalized 0–1000 by default (`--pixels` switches to screen pixels). Templates are stored as `<package>__<name>.tpl` grayscale crops on the phone and matched at fixed scale (similarity threshold 0.82) for `img:` nodes; they are not rotation/scale invariant, background-heavy crops can false-match, and a crop should be retaught if the UI scale changes. `octodroid learn --delete-template <name> [--app <pkg>]` removes one or all apps' templates.

**Honest limits:** pixel/region/template/OCR probes rely on Android 11+ `AccessibilityService.takeScreenshot` (MediaProjection mode was removed). Matching and region diffing are coarse and CPU-bound; frame-capture rate limits on real devices have not been benchmarked or researched, and _fast action games, twitch shooters, or rapid 3D camera motion_ are not supported well because capture latency, template scale changes, and motion blur break these heuristics. Turn-based, menu-driven, puzzle/idle games and mostly-static opaque UIs are the intended targets. OCR via tier-2 depends on on-device Tesseract/ML Kit availability; the optional CNN icon detector still requires opting into the AGPL-3.0 model (see NOTICE).

## Learned state table

`octodroid learn` prints the persistent state table (`stateCount`, `transitionCount`, states with labels, resource IDs, visit counts, optional `name`, and recorded action edges with `targetName`). `octodroid learn --reset` clears it. Use `octodroid do --learn ...` to populate it during normal flows.

```bash
octodroid do --learn --compact "click btn:Login expect visible:Inbox"
octodroid learn --limit 10
octodroid learn --name-state 3f9a2c1b7d4e8f01 inbox
octodroid learn --name-state <game_state_id> game
octodroid learn --bind inbox "click btn:Open" game
octodroid learn --bind lobby "tap img:play" game
octodroid learn --current --action "tap img:play"
```

`--current` classifies the live screen and returns a machine-readable status: known screens report `status: "known_state"`, `llmNeeded: false`, the state `id`/`name`, and recorded `actions`; when `--action` is given it reports `actionFound` and `nextState`. Unknown screens report `status: "unknown_state"`, `llmNeeded: true`, and observed labels/resource IDs so an agent only wakes its LLM on `unknown_state`. Known screens whose action is not yet recorded report `actionFound: false` with `llmNeeded: false`, signaling exploration rather than a novel screen.

Named states and explicit `--bind` edges are manually editable building blocks for `compile` state matching and locator enrichment.

## Compiled skills and replay

```bash
# Compile a linear flow (offline; add --observe to read the live screen for the first fingerprint/locators)
octodroid compile login --app com.example.mail --param email=me@example.com \
  -- "fill:edit:Email=$email" "click:btn:Login expect visible:Inbox" "wait_for:Inbox"

# Deterministic replay: parameter slots, loose fingerprint check, weighted locators, auto-dismiss
octodroid replay login --app com.example.mail --param email=you@example.com

# Versions, stats, and >50% failure flag
octodroid skills list
octodroid skills show login --app com.example.mail
octodroid export login --app com.example.mail --format maestro --out login.yaml

```

# Skills v2 metadata: formatVersion 2, environment (package/appVersion/locale/screenClass/orientation/density/androidMajor), taskText, origin (kind/taskId/sourceFile), assertions, healPolicy, healHistory, stepStats, and per-step id/target/assertions/optional. v1 skill files still load with defaults.

- **Compile:** linear action and `extract:` statements only (rejects `if`/`repeat`; expand control flow first). Skills are saved under `OCTODROID_SKILLS_DIR` (default `~/.octodroid_skills`), keyed per app when `--app` is passed. Each step records an optional state fingerprint and weighted locators: resource ID `100` > text `60` > canvas template/OCR `55` > index `10`. Locators are enriched from the learned state table when action/state transitions were recorded; otherwise from `--observe` for the first step.
- **Replay:** no LLM calls during normal execution. Parameters (`$name` / `${name}`) are required unless a default was saved with `--param name=default`. State fingerprints use loose matching by default (package + shared resource IDs or ≥40% shared labels) and exact-only with `--strict-state`. Before each step replay auto-dismisses matched interruption rules/system dialogs and retries safe "not found" failures once after dismissal. It rewrites the action to the highest-weight locator visible on the current screen.
- **Bounded step repair:** `replay` supports `--fallback-cmd <shell command>` (receives failure JSON on stdin, returns `{"steps":[...]}` or `{"handoff":true}`); `flow` and `test` also support `--heal` to call an OpenAI-compatible model for the failed step only. The model/command sees the failed/executed step, remaining steps and current screen nodes; it returns a small list of Octodroid steps or handoff. Budget: at most **1** repair call per failed step, **2** consecutive repaired steps, and **5** calls per run (from `healPolicy`; defaults match). Without a provider (or when the budget is hit), replay stops with `status:"handoff"`, `handoff:true`, the completed steps, the failed step, and remaining steps instead of guessing. `healPolicy.enabled=false` refuses repair.
- **Verified recovery versions:** a repair is committed as a new skill version (`source:"recovery"`) only after the **whole** replay passes (a partial replay after a repair never publishes). Committed repairs splice replacement steps into the flow, add a `healHistory` entry (`HealEvent`: from/to version, failed step id/attempt, before/after screen summary, verified, model, llmCalls, tokens) and update `stepStats`/flaky tracking. At most the latest **3** versions are kept. Every replay records attempts/successes/failures; skills with failure rate **>50%** are flagged (`flagged:true`, `flagReason`).
- **Maestro export:** maps click/long-click/fill/wait/scroll/system steps and locators to Maestro-style YAML; canvas/HITL/extract or unknown steps are emitted as comments rather than silently dropped. Maestro does not run Octodroid canvas selectors directly, so review exported canvas flows.
- **Maestro import:** `octodroid import flow.yaml [--name <skill>] [--app <pkg>] [--out file]` parses common Maestro commands (`launchApp`, `tapOn` id/text/accessibility/point, `longPressOn`, `doubleTapOn`, `inputText` merged with previous tap, `assertVisible`, `assertNotVisible`, `back`, `pressKey` BACK/HOME/ENTER/APP_SWITCH, `hideKeyboard`, `waitForAnimationToEnd`, `scroll`, `scrollUntilVisible`, `swipe` direction or start/end, `extendedWaitUntil`, `openLink`), converts `${var}` → `$var` params, preserves imported weighted locators, records unsupported commands as warnings, and saves a v2 skill with `origin.kind = "maestro_import"`. Round-trip export/import is covered by tests.
- **Native Maestro flow runner:** `octodroid flow flow.yaml [--param k=v]... [--dry-run]` imports a Maestro flow in memory and executes it through the deterministic replay engine on Octodroid's accessibility bridge — no JVM/Maestro server/driver. `--heal` enables bounded LLM repair of only the failed step (requires `OCTODROID_LLM_KEY`/`OPENAI_API_KEY`, optional `--model`/`--llm-url`); `--fallback-cmd` uses an external repair command. After a fully verified pass with committed repair, `--out updated.yaml` (or `--update` to overwrite the source) writes the repaired Maestro YAML; `--save-skill` saves the versioned skill JSON; `--dry-run` validates/prints compiled steps and warnings without a device. Unsupported Maestro features currently warn and are skipped: `runFlow`/`repeat`/`retry` control flow, JavaScript `runScript`/`evalScript`/`assertTrue`, `clearState`/`stopApp`/`killApp`, `eraseText`, AI assertions/screenshot assertions, media/location/orientation/system toggles. `scrollUntilVisible` currently scrolls down only.

### QA suites on skills and Maestro flows (self-healing tests)

A suite case can replay a saved skill **or** a Maestro YAML flow with 0 LLM calls and then run assertions:

```json
{
  "name": "checkout-suite",
  "cases": [
    {
      "name": "login-add-to-cart",
      "package": "com.example.shop",
      "skill": "task-loginaddtocart-a1b2c3d4",
      "params": { "email": "me@example.com" },
      "steps": ["assert_visible:Checkout", "assert_text:id:cart_total=$10"]
    },
    {
      "name": "maestro-checkout",
      "package": "com.example.shop",
      "flow": "flows/checkout.yaml",
      "params": { "email": "me@example.com" },
      "assertions": ["assert_visible:Checkout"]
    },
    { "name": "launch-only", "steps": ["launch:com.android.settings", "assert_visible:Search settings"] }
  ]
}
```

- Cases with `skill` load the saved skill; cases with `flow` (alias `flowFile`/`maestro`) load a Maestro YAML path relative to the suite file (or cwd/absolute). Both replay with `params`, auto-dismiss enabled, and no repair by default; the case fails with the replay handoff reason if replay doesn't finish. Assertions (`assert_visible:`, `assert_gone:`, `assert_text:<selector>=<expected>`) can be `steps` or `assertions`.
- `--heal [--model name] [--llm-url url]` enables bounded LLM step repair; `--fallback-cmd <cmd>` enables an external repair command; `--update-flows` writes a fully verified healed Maestro flow back to its YAML file. `--no-heal` records strict policy and keeps replay-only behavior. `--recover` remains accepted for legacy step cases.
- Results include `skill`, `llmCalls`, `actions`, `healed`, and `healPolicy`; JUnit XML and HTML reports include the same information, and failing cases still save failure screenshots with `--artifacts-dir`.
- `octodroid test --devices d1,d2` / `--all-devices` runs cases in parallel per device; non-skill step cases keep the existing direct `steps` execution behavior.

**Honest limits:** compile does not yet support control flow (`if`/`repeat`/`extract` expressions beyond linear extract), and skill quality depends on recorded state-table transitions or `--observe`; Maestro control flow (`runFlow`/`repeat`/`retry`) and JS conditions are not yet supported by the native flow runner. Live-device replay/flow/QA runs are verified with unit tests plus smoke runs where noted.

## Benchmarks

`octodroid bench` runs a fixed, non-destructive task suite and reports per-task `llmCalls`, `promptTokens`, `completionTokens`, `tokens`, `steps`, `wallMs`, `llmMs`, `deviceMs`, and `success` plus totals. `llmMs` is time spent waiting on LLM provider responses (measured around each model call by `octodroid task`); `deviceMs = wallMs - llmMs` is actual device/CLI execution time. The built-in suite lives in [`benchmarks/settings_tasks.json`](../benchmarks/settings_tasks.json) and targets AOSP-like Settings labels; copy it and use `--tasks custom.json` for OEM/Android versions or your own app flow. `--list` validates and prints the suite without touching a device.

```bash
octodroid bench --list
octodroid bench --format table --label after --save after.json
octodroid bench --format markdown --compare before.json --label after
# Measure an external LLM agent/planner on the same fixed tasks
octodroid bench --agent-cmd './my-agent --task-stdin' --format table
```

- Default mode executes each task's guarded steps through the deterministic CLI stack (`plan::execute_live`), so it reports **0 LLM calls / 0 model tokens** and counts executed step checkpoints. Optional post-step checks use the `expect` condition (`visible:`, `text:`, `pkg:`, `px:`, `region:changed`).
- `--agent-cmd <cmd>` sends each task as JSON on stdin and expects one JSON object on stdout: `{"success":true,"llmCalls":1,"promptTokens":100,"completionTokens":40,"steps":3,"llmMs":1200,"error":null}` (snake_case metric keys are also accepted; `succeeded` + `usage` task summaries are parsed too). Wall-clock is measured by the bench runner around the command; `llmMs` is subtracted to compute `deviceMs`.
- `--save report.json` writes a baseline report; `--compare baseline.json` adds `comparison.summary` and `comparison.tasks` deltas (`current - baseline`) for success, LLM calls, prompt/completion/total tokens, steps, wall-clock, LLM wait, and device time (use `deviceMs` to compare execution time without AI response wait), with task status `same|improved|regressed|new|removed`.
- Formats: `json` (default, compact), `table` (tab-separated), or `markdown`/`md` (README-ready tables). Failing tasks are still reported and saved, then the command exits non-zero.

**Honest status:** the fixed Settings suite has been measured on an API 35 emulator and against Mobilerun Cloud (see the README table); physical phones, repeated runs, and other competitors (UI-TARS, Mobile-Agent, Maestro/Appium) are still unverified.

## Legacy fuzzy helpers (deprecated)

Kept for backwards compatibility with old scripts, but not used by `octodroid task` and not recommended for new flows:

- `smart_click:`, `smart_fill:`, `smart_wait:` fuzzy steps
- `octodroid find` fuzzy candidate ranking
- spatial selectors (`below:`, `above:`, `left-of:`, `right-of:`, `near:`)
- `--recover` fuzzy retry recovery

These rely on heuristic label matching and can miss OEM/UI changes. Prefer `octodroid task` (fresh indexed tree + LLM) or exact selectors from `ui`/`dump` with guarded postconditions.

## Environment variables

| Variable | Default | Purpose |
|---|---|---|
| `OCTODROID_URL` / `OCTODROID_TOKEN` | — | Connection overrides; otherwise `~/.octodroid_bridge.json` |
| `OCTODROID_TIMEOUT_SECS` | `300` | HTTP/daemon client timeout |
| `OCTODROID_DAEMON_SOCKET` | runtime dir | Override daemon Unix socket path |
| `OCTODROID_STATE_TABLE` | `~/.octodroid_state_table.json` | Learned UI state table path |
| `OCTODROID_SKILLS_DIR` | `~/.octodroid_skills` | Compiled skill storage directory |
| `OCTODROID_LLM_KEY` / `OPENAI_API_KEY` | — | API key for `octodroid task` (required for the LLM loop) |
| `OCTODROID_LLM_URL` / `OPENAI_BASE_URL` | `https://api.openai.com/v1` | OpenAI-compatible chat-completions base URL |
| `OCTODROID_LLM_MODEL` / `OPENAI_MODEL` | `gpt-4o-mini` | Model name for `octodroid task` (override with `--model`) |
| `OCTODROID_TASKS_DIR` | `~/.octodroid_tasks` | Persisted task/trajectory store |

## Recipes

```bash
# Known flow — launch, wait, click exact id, fill, submit
octodroid do --compact \
  "launch:Settings" \
  "wait_for:Search settings" \
  "click:#search_action_bar_title" \
  "fill:#search_action_bar_title=wifi" \
  "press_enter" \
  "wait_for:Wi-Fi"

# Unseen form or open-ended goal — LLM loop on fresh indexed tree
octodroid task "Open https://example.com/form, fill in the email and password, and submit"

# Discover before writing a deterministic script
octodroid ui
octodroid dump

# Extract a value
octodroid do --compact "launch:Settings" "wait_for:Battery" "click:Battery" "capture:Battery=([0-9]+%)"

# Guarded script with postconditions and extracted variable
octodroid do --compact --until-surprise --on-unexpected dismiss \
  "launch com.mail" \
  "click #3 expect visible:Email" \
  "extract:code=OTP: ?([0-9]{6})" \
  "fill #4=$code" \
  "click #5 expect visible:Inbox"

# Human-in-the-loop (blocks until the user taps Resume on the phone)
octodroid do --compact "hitl:Complete the 2FA prompt on the phone"
```

## Troubleshooting

| Symptom | Fix |
|---|---|
| `Press Start in Octodroid to allow control` | Open the Octodroid app and tap **Start** |
| `Unauthorized` | Re-pair with the current token: `octodroid pair <URL> <TOKEN>` (rotate with `octodroid tokens rotate` if lost) |
| `Primary pairing token required` | Run security commands with the primary token shown in the app |
| `Rate limit exceeded` (`429`) | Wait for `Retry-After` seconds; reduce batch size or request frequency |
| `Blocked by app scope` / `scope_blocked` | Add the package with `octodroid scope set ...` or use a token with the right scope |
| `Safety confirmation not granted` / `safety_denied` | Tap **Allow** on the phone overlay, or run `hitl:` for a manual handoff |
| Phone unreachable | Confirm phone and laptop are on the same Wi-Fi, or use Public mode for an HTTPS tunnel |
| `Accessibility service not enabled` | Enable Octodroid under Android Accessibility settings |
| `find` or `ui` fails on an old APK | Rebuild/install the latest APK so the structured `/nodes` endpoint exists |
| `tesseract` missing during `ocr` | Install `tesseract-ocr` on the laptop |
| Need to hand the phone back | Run `octodroid unlock`, then tap **Start** in the app before resuming agent control |
