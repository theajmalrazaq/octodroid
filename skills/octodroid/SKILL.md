---
name: octodroid
description: Control a real Android phone with the Octodroid Rust CLI (octodroid): inspect UI trees, run batched action scripts, use fuzzy smart selectors and bounded recovery, capture text, and hand off to a human. Use for Android automation without ADB or MCP.
---

# Octodroid — Android automation from the shell

`octodroid` is a local Rust CLI that controls the Octodroid Android app over Wi-Fi or a public HTTPS tunnel. Drive it with normal shell commands: no ADB, no MCP server, no Python bridge, and no screenshot reading for normal UI tasks.

## Operating rules

1. **Go straight to the CLI.** Do not read Octodroid source, ping the phone, start ADB, or probe transport first. Run `octodroid status` once if you are unsure whether pairing works. If it reports missing pairing, auth failure, or phone offline, ask the user to open the Octodroid app, press **Start**, and run the copied `octodroid pair <URL> <TOKEN>` command.
2. **Choose the driver.** For open-ended tasks or unfamiliar/OEM UIs use the LLM-driven loop: `octodroid task "<goal>"` (fresh indexed accessibility tree each step, one exact model tool call per action, no fuzzy selector guessing; tasks/trajectories in `octodroid tasks`). For known/repeatable flows use guarded scripts `octodroid do ...`. An MCP host can call `octodroid mcp` (`run_task`, status, trajectory, stop/steer, direct `act`/`get_ui_state`).
3. **Observe with `dump` or `ui`.** `octodroid dump` prints the compact current viewport tree; `octodroid ui` prints the annotated tree with center and normalized 0-1000 coordinates; `octodroid ui --json` adds exact bounds and is best for programmatic inspection. Do not call `screenshot` unless the screen is visual/canvas-based or the accessibility tree is empty.
3. **Act in batches with `do`.** Prefer `octodroid do --compact --recover "<step1>" "<step2>" ...` with 2–5 obvious steps per call. Add `--fast` for keypads, forms, and deterministic sequences (skips intermediate diffs/settles; the last step is still diffed). Read `diffText` from the response instead of making extra `dump` calls. Add `--verbose` only while debugging.
4. **Prefer stable selectors from the tree.** Use `#<node-id>`, `id:<resource-id>`, `#<resource-id>`, `btn:<text>`, `edit:<text>`, or `exact:<text>`. For duplicate labels or unseen forms, use spatial selectors: `edit:below:Email`, `btn:right-of:Total`, `above:`, `left-of:`, `near:`. Bare text matches label/content-description.
5. **For unseen screens use smart steps.** `smart_click:<text>`, `smart_fill:<field>=<value>`, and `smart_wait:<text>` rank candidates fuzzily and auto-scroll when needed. Optional prefixes: `btn:`, `edit:`, `exact:`; leading imperative verbs `click`, `tap`, `press`, `select` are ignored. `octodroid find --role btn|edit|any [--limit N] <query>` returns ranked candidates (`score`, `center`, `normCenter`) without acting.
6. **Recover instead of retrying blindly.** `--recover` retries failed click/fill/wait steps once after auto-dismissing common system dialogs, re-observing, scrolling, and fuzzy-matching. If it still fails, inspect `candidates`/`diagnostics`, call `octodroid ui`, and choose a concrete selector or coordinate.
7. **Verify navigation and input.** Use `wait_for:<selector>`, `wait_any:<a|b|c>`, `wait_gone:<selector>`, or `capture:<pattern>` / `capture:<selector>=<pattern>`. `wait_any` returns the matched alternative in `captured`. Do not assume a tap worked; check `diffText` or a follow-up wait.
8. **Keyboard, scrolling, and system dialogs.** Use `hide_keyboard`, `dismiss` (clicks safe negative dialog buttons such as Don't allow/Not now/OK; never Allow/Grant), `press_enter`, `scroll:down|up`, `scroll_to:<selector>`, `back`, and `home`. Never start a new-app task with `back`; use `launch:<app_or_pkg>` or `open_url:<url>`.
9. **Use coordinates last.** `tap_pct:<x>,<y>`, `tap:<x>,<y>`, `drag_pct:<x1>,<y1>;<x2>,<y2>[@<ms>]`, and `drag:...` are fallbacks for canvas/WebView/games. `ui` shows normalized 0-1000 coordinates; `screenshot --grid` overlays a 0-1000 grid and `--som` labels elements with `#id` boxes.
10. **Human handoff.** For CAPTCHA, 2FA, login, or any manual step run `hitl:<reason>`. It unlocks touch on the phone and waits until the user taps **Resume** on the overlay, then continues. `octodroid unlock` dismisses the working overlay/touch lock (control pauses until Start is pressed again). Tell the user briefly what to do on the phone.
11. **Respect safety and scope.** Payment, send/publish, and install actions (and coordinate taps in messaging apps, `.apk`/`mailto:`/`sms:` URLs, store launches) trigger an on-phone **Deny / Allow** confirmation; an action that fails with `security_blocked`, `scope_blocked`, `safety_denied`, `Primary pairing token required`, or HTTP `429` must not be worked around. Tell the user the exact error, use `octodroid scope show`/`octodroid tokens list` to inspect policy, and wait for confirmation or a policy change.

## Keep context small

- Use `--compact` so `do` returns only `{ok, captured, error, diffText}` (plus diagnostics/recoveries when relevant).
- Batch common flows; avoid one CLI call per field or tab.
- Use `capture` or `find` instead of dumping whole trees when only one value or element is needed.
- Parse JSON output with `jq` inside shell commands; return only the needed fields.
- Wait with the built-in `wait_for` / `wait_any` / `wait_gone` rather than shell sleep loops.

## CLI reference

```bash
octodroid status                    # health + started state + mode
octodroid apps [--refresh]          # installed apps (JSON: name, packageName)
octodroid dump                      # compact viewport tree
octodroid ui [--json] [--tier2]     # full annotated tree; --tier2 on-device OCR + optional CNN
octodroid find [--role btn|edit|any] [--limit N] <query>
octodroid screenshot [--grid] [--som] [path]
octodroid ocr                       # screenshot + Tesseract OCR (tesseract-ocr required)
octodroid unlock                    # hide working overlay / release touch lock
octodroid canvas [--out path] [--no-screenshot]  # sparse/canvas nodes + normCenter + grid screenshot
octodroid learn [--limit N] [--reset]            # inspect/reset learned state table
octodroid learn --current [--action <action>]     # classify screen; llmNeeded only on unknown_state
octodroid learn --app <pkg> --crop <name> --rect x,y,w,h  # teach img:<name> template
octodroid canvas pixel <x>,<y> | canvas region [key] [--rect x,y,w,h]
octodroid compile <name> [--app <pkg>] [--observe] [--param k=v]... -- <step>...  # save versioned skill
octodroid replay <skill|path> [--app <pkg>] [--param k=v]... [--fallback-cmd <cmd>]  # no-LLM replay
octodroid skills [list | show | delete] [--app <pkg>]  # versions, stats, >50% failure flag
octodroid export <skill|path> [--format maestro] [--out file]  # Maestro-style YAML
octodroid goto "<A > B>" [--app <pkg>] [--dry-run]  # breadcrumb path-find through screen graph
octodroid graph [--app <pkg>]       # inspect cached screen graph
octodroid bench [--tasks file.json] [--format json|table|markdown] [--compare baseline.json] [--save report.json] [--agent-cmd <cmd>] [--list]
                                    # fixed-task benchmark: LLM calls, tokens, steps, wallMs, success
octodroid watch [--kind text|selector|package] [--timeout-ms N] <query>  # wait on-device event
octodroid watch --list | --cancel [id]
octodroid watch --rules [--enable id | --disable id]  # toggle built-in interruption dismissal
octodroid do [--fast] [--compact] [--verbose] [--recover] [--learn]
             [--on-unexpected dismiss|stop|ask] [--until-surprise] <step>...
octodroid task [--model name] [--llm-url url] [--max-steps N] [--vision] <goal...>
octodroid tasks [list | show <id> | trajectory <id> | stop <id> | send <id> <msg...>]
octodroid mcp                       # MCP stdio server for agent hosts
octodroid pair <URL> <TOKEN>
octodroid tokens [list | create <label> [--app <pkg>]... [--scope pkg1,pkg2] | revoke <id> | rotate]
octodroid scope [show | set <pkg> [<pkg>...] | clear]
octodroid audit [--since <seq>] [--limit <n>]
octodroid daemon [status|stop]
octodroid sdk                       # built-in cheatsheet
```

- `do --fast`: skip intermediate diffs/settles inside a batch; last action still diffs.
- `do --compact`: short JSON result with captured values and final `diffText`.
- `do --verbose`: keep per-action diffs for debugging.
- `do --recover`: bounded recovery (dismiss, scroll, fuzzy-resolve) for recoverable failures.
- `do --on-unexpected dismiss|stop|ask` + `--until-surprise`: guarded-script policy for unexpected dialogs, failed actions, and failed postconditions.
- Connection overrides: `OCTODROID_URL` / `OCTODROID_TOKEN` (else `~/.octodroid_bridge.json`).
- Tuning: `OCTODROID_SMART_SCROLLS` (default 2), `OCTODROID_RECOVER_SCROLLS` (default 4), `OCTODROID_SMART_WAIT_MS` (default 5000), `OCTODROID_TIMEOUT_SECS` (default 300).

## Step DSL

| Step | Meaning |
|---|---|
| `launch:<app_or_pkg>` | Launch by app name or package |
| `open_url:<https://...>` | Open URL in the phone browser |
| `click:<selector>` | Tap matching node |
| `long_click:<selector>` | Long-press matching node |
| `fill:<selector>=<text>` | Focus node and set text |
| `press_enter` | Submit focused input via IME Enter |
| `wait_for:<selector>` | Wait until visible (max ~5s or settle timeout) |
| `wait_any:<a|b|c>` | Wait for any alternative; matched value in `captured` |
| `wait_gone:<selector>` | Wait until selector disappears |
| `scroll:down|up` | Scroll screen |
| `scroll_to:<selector>` | Scroll until selector appears |
| `capture:<regex>` or `capture:<selector>=<regex>` | Extract first regex match from screen/node text |
| `smart_click:<text>`, `smart_fill:<field>=<text>`, `smart_wait:<text>` | Fuzzy intent actions with auto-scroll |
| `tap:<x>,<y>` / `tap_pct:<x>,<y>` | Coordinate tap (pixels or 0-100 percent) |
| `drag:...` / `drag_pct:...` | Multi-point path `x1,y1;x2,y2[;...][@ms]` |
| `back`, `home`, `recents`, `dismiss`, `hide_keyboard` | Key/system/overlay actions |
| `hitl:<reason>` (alias `wait_human:`) | Wait for human input; phone shows reason + Resume |

## Guarded scripts

Use guarded statements when a flow has several steps and you want one CLI call that stops with a useful diff at the first mismatch:

- `<step> expect <condition>` — postcondition checked against `/nodes` after the step.
- Conditions: `visible:<selector>`, `gone:<selector>`, `text:<substring>`, `pkg:<package>`, `!<condition>`.
- `if <condition> then <step>` — conditional step.
- `repeat <step> until <condition> max <N>` — bounded loop (default max 10).
- `extract:<name>=<regex>` — capture a variable from screen text; use `$name` or `${name}` in later steps/conditions.
- `--on-unexpected stop|dismiss|ask` (default `stop`) — stop with diff, dismiss a safe dialog and retry, or call `hitl:` and retry.
- `--until-surprise` — proactively check for unexpected system dialogs before each statement.
- Plan output includes `checkpoints`, `variables`, `surprises`, and final `diffText`. Postcondition retries never replay the preceding action.

```bash
octodroid do --compact --until-surprise --on-unexpected dismiss \
  "launch com.mail" \
  "click btn:Login expect visible:Email" \
  "extract:code=OTP: ?([0-9]{6})" \
  "fill edit:below:OTP=$code" \
  "if visible:Allow then click btn:Allow" \
  "repeat click btn:Next until visible:Done max 8" \
  "click btn:Verify expect visible:Inbox"
```

## On-device watchers

For background events or toasts without polling `/nodes`, register a watcher on the phone: `octodroid watch --kind text|selector|package [--max-events N] [--timeout-ms N] [--cooldown-ms N] [--background] <query>`. Foreground mode waits for the first matching event and returns `{ok, watcherId, event}`; `--background` returns the watcher id immediately; `--list` and `--cancel [id]` manage rules. Use `--kind selector` for `btn:`/`edit:`/`#id` selectors and `--kind package` for app/package transitions.

Built-in interruption rules (`permission_dialog`, `crash_dialog`, `rate_us_prompt`, `update_prompt`, `ad_prompt`) auto-dismiss common popups with safe negative buttons during waits and guarded `do` plans; toggle them with `octodroid watch --rules` / `--disable <id>` / `--enable <id>`. Guarded responses report them in `dismissed`. When a flow is waiting on a human (`hitl:`), `/health` / `octodroid status` reports `paused: true`, `needsHuman: true`, and `pausedReason`.

## Canvas / games and learned states

- `octodroid canvas` returns nodes from `/nodes?tier2=1` with `normCenter` (0–1000) plus a grid screenshot; use `tap_pct:<x>,<y>` / `drag_pct:...` when `canvasMode` is true or the tree is sparse.
- `octodroid do --learn ...` records before/after screen states and transitions in `~/.octodroid_state_table.json`; inspect with `octodroid learn [--limit N]` and clear with `--reset`. Name states with `learn --name-state <id> <name>` and bind actions with `learn --bind <from> "<action>" <to>`.
- Canvas selectors: `img:<name>` (learned grayscale template, teach with `learn --app <pkg> --crop <name> --rect x,y,w,h` in 0–1000 coords), `ocr:"text"` (on-device OCR node). Conditions: `px:<x>,<y>=<#RRGGBB>` and `region:changed[:<key>]` (first call is a baseline, `changed:false`). Guarded `do` auto-enables tier-2 OCR/template perception on sparse/opaque screens and reports `canvasMode`/`canvasAuto`.
- `learn --current [--action <action>]` returns `llmNeeded: true` only for `unknown_state`; skip LLM calls while `status` is `known_state`. Known screens with `actionFound:false` mean the action is unrecorded, not that the screen is new.
- Limits (be honest): these heuristics suit turn-based/menu/puzzle/idle games and static opaque UIs. Fast action/twitch/3D camera-motion games are not reliable; template matching is fixed-scale grayscale (crop distinctive content; background-heavy crops can false-match), region diff is coarse, and frame-capture rate limits are unbenchmarked (consecutive captures retry briefly) and require Android 11+ `AccessibilityService.takeScreenshot`.

## Compiled skills, replay, and goto

- Use `compile` for repeated deterministic flows. It saves parameter slots (`$name`), per-step state fingerprints, and weighted locators (resource ID > canvas template/OCR > text > spatial > index). Compile supports linear actions and `extract:` only; `if`/`repeat` are rejected, so expand control flow first.
- Use `replay` instead of re-reasoning the same flow: it makes no LLM calls, checks state fingerprints loosely by default (`--strict-state` for exact), auto-dismisses interruption dialogs, and rewrites selectors to the best visible locator. Its failure report is machine-readable: `status:"handoff"`, completed steps, failed step, and remaining steps.
- Fallback is bounded and opt-in: `--fallback-cmd <cmd>` receives failure JSON on stdin and returns `{"steps":[...]}`. Limits are 1 call per failed step, 2 consecutive steps, and 5 per run; without recovery, replay stops and hands back progress. Successful recovery is saved as a new version (max 3 versions kept); skills failing >50% are flagged.
- Use `goto "Settings > Wi-Fi"` after states/actions were recorded (`do --learn`, `learn --name-state`, `learn --bind`) to execute a cached screen-graph route; `--dry-run` previews it. `export --format maestro` converts a compiled flow to YAML (unsupported steps are comments).

## Security and safety

- Every bridge request needs the paired token (`Authorization: Bearer ...`). `tokens list` shows ids/labels/scopes/primary/revoked metadata (never secrets); `tokens create <label> --app <pkg>...` creates a scoped token; `tokens rotate` rotates the token in use and updates `~/.octodroid_bridge.json`; `tokens revoke <id>` revokes a non-primary token. Security admin endpoints require the primary token; a non-primary token can only rotate itself.
- `scope show|set <pkg>...|clear` controls the device-wide app allowlist; a token's own scope narrows it (intersection). Scope is enforced against the launch target, URL browser package, or active package, and restricted tokens are blocked from reading screen trees/screenshots (`/nodes`, `/dump`, `/screenshot`, `/pixel`, `/region`) while an out-of-scope app is active; violations return `scope_blocked`.
- The SafetyGate shows **Deny / Allow** on the phone for payment/purchase/checkout, send/post/publish/submit, install/update/uninstall, bank/payment app clicks, coordinate taps in messaging apps, `.apk`/`mailto:`/`sms:` URLs, and store launches. It times out to deny after ~120s and returns `settledBy: "security_blocked"` with status `safety_denied`. Use `hitl:` for manual handoffs rather than trying to bypass confirmation.
- Rate limits return HTTP `429` with `Retry-After` (requests, actions per batch, failed auth). `audit [--since <seq>] [--limit <n>]` reads `{ok, entries:[{seq,ts,tokenId,tokenLabel,method,path,action,selector,status,detail}], lastSeq}`; raw tokens/secrets are never logged.
- Core security logic (SafetyGate, token store, scope, rate limiter, audit) is unit-tested on the JVM, and the CLI is tested in Rust; the device-level Allow/Deny overlay, tunnel/local auth, rotation, and rate-limit behavior have not been verified on a real phone in this repo, so report failures accurately and ask the user to check the phone.

## Benchmarks

- Use `octodroid bench --list` to inspect the fixed task suite, `--tasks custom.json` to supply your own tasks, and `--format table|markdown` for readable reports. Default deterministic execution reports 0 LLM calls/tokens and counts executed steps; `--agent-cmd <cmd>` measures an external LLM agent/planner receiving task JSON on stdin and returning `{success, llmCalls, promptTokens, completionTokens, steps}`.
- Save a baseline with `--save before.json`, then run `--compare before.json --label after` to print before/after deltas per task and total. Do not claim device or competitor improvements without real measurements on the same fixed tasks.

## Recipes

```bash
# Known flow — launch, wait, click by text/id, verify
octodroid do --compact --recover \
  "launch:Settings" \
  "wait_for:Search settings" \
  "click:#search_action_bar_title" \
  "fill:#search_action_bar_title=wifi" \
  "press_enter" \
  "wait_for:Wi-Fi"

# Unseen form — spatial + fuzzy selectors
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

# Human step (blocks until user taps Resume on the phone)
octodroid do --compact "hitl:Complete the 2FA prompt on the phone"
```
