---
name: octodroid
description: Control a real Android phone with the Octodroid Rust CLI (octodroid): run live LLM-driven tasks on a fresh indexed UI tree, inspect UI trees, and hand off to a human. Use for Android automation without ADB or MCP. No replay, no compiled skills, no deterministic step scripts.
---

# Octodroid — live LLM Android automation from the shell

`octodroid` is a local Rust CLI that controls the Octodroid Android app over Wi-Fi or a public HTTPS tunnel. The task loop is live LLM Code Mode with SSE streaming: the model reads the current phone screen and decides every step. There is no replay, no skill compilation, no Maestro/flow runner, and no deterministic step scripting.

## Operating rules

1. **Go straight to the CLI.** Do not read Octodroid source, ping the phone, start ADB, or probe transport first. Run `octodroid status` once if unsure whether pairing works. If pairing is missing/offline, ask the user to open the app, press **Start**, and run the copied `octodroid pair <URL> <TOKEN>` command.
2. **Use `octodroid task` for phone actions.** The task loop always streams `stream:true` from the model and runs fresh OctoScript each turn:
   ```bash
   octodroid task "Open Settings, search for About phone, and report the Android version"
   ```
   Do not use replay/compile/flow/do because those commands no longer exist.
3. **Observe with `dump` or `ui` before acting only when you need to inspect.** Use `octodroid dump` for the compact viewport tree, `octodroid ui --json` for exact bounds and fields, and `octodroid ui --tier2` for merged accessibility + OCR/detector nodes. Do not call `screenshot` unless the screen is visual/canvas-based or the tree is empty.
4. **Use exact node indices from the live tree inside OctoScript.** `ui()`/`observe()` and `find()` return node indices; pass those indices to `click(index)` / `fill(index, text)`. Never guess indices or hardcode selectors.
5. **Keep each block small and checked.** Ask the model/Via `task` for 1–5 steps toward the next visible goal using `wait_for_text`, `find`, and safe `if` checks so calls stop when the screen is unexpected. `task` always streams; safe statements run as they arrive and actions wait for the full block.
6. **Verify results.** Use `complete(true, "...")` only after checking the expected screen or value; otherwise return `complete(false, "reason")`.
7. **Human handoff.** Inside OctoScript use `ask_human(reason)` for CAPTCHA/login/2FA/manual steps; `octodroid unlock` dismisses the working overlay/touch lock.
8. **Respect safety and scope.** Payment, send/publish, and install actions, risky coordinate taps, `.apk`/`mailto:`/`sms:` URLs, and store launches require on-phone **Deny / Allow** confirmation. Never work around `security_blocked`, `scope_blocked`, `safety_denied`, `Primary pairing token required`, or HTTP `429`; report the exact error and use `octodroid scope show` / `octodroid tokens list` to inspect policy.

## Keep context small

- Use `--timing` to inspect phase timings, `actions`, `act_requests`, and `est_prompt_tokens`.
- Use `--batch` so consecutive actions go in one `/act` request; the phone stops on the first failure.
- Use `--keep-observations` / `--keep-exchanges` and `--actions-per-block` / `--observations-per-block` to tune context and block budgets.
- Prefer `ui --tier2` / `canvas` only for sparse or canvas/game screens; when the tree is normal, use `dump` or `ui --json`.
- Parse JSON output with `jq` and return only the needed fields.

## CLI reference

```bash
octodroid status                    # health + started state + mode
octodroid pair <URL> <TOKEN>
octodroid devices [list|use <name>|remove <name>|status]
octodroid tokens [list | create <label> [--app <pkg>]... [--scope pkg1,pkg2] | revoke <id> | rotate]
octodroid scope [show | set <pkg> [<pkg>...] | clear]
octodroid audit [--since <seq>] [--limit <n>]
octodroid adb <devices|install|uninstall|grant|clear|push|pull|logcat|forward|setup>
octodroid apps [--refresh]
octodroid dump
octodroid ui [--json] [--tier2]
octodroid screenshot [--grid] [--som] [path]
octodroid ocr
octodroid unlock
octodroid canvas [--out path] [--no-screenshot]
octodroid canvas pixel <x>,<y> | canvas region [key] [--rect x,y,w,h]
octodroid watch [--kind text|selector|package] [--timeout-ms N] <query>
octodroid watch --list | --cancel [id]
octodroid watch --rules [--enable id | --disable id]
octodroid task [--model name] [--llm-url url] [--max-steps N] [--vision] [--timing] [--batch]
               [--keep-observations N] [--keep-exchanges N]
               [--actions-per-block N] [--observations-per-block N] <goal...>
octodroid tasks [list | show <id> | trajectory <id> | stop <id> | send <id> <msg...>]
octodroid daemon [status|stop]
octodroid sdk                       # built-in cheatsheet
```

## OctoScript builtins

- `ui()` / `observe()` → `{package, width, height, count, nodes:[{index,label,desc,id,class,clickable,editable,scrollable,focused,checked,x,y}]}`
- `find(text)` / `find_all(text)`
- `click(index)`, `long_click(index)`, `fill(index, text)`
- `tap(x,y)`, `tap_pct(x,y)`, `drag(x1,y1,x2,y2,ms?)`, `scroll("up"|"down")`, `swipe(...)`
- `launch(app)`, `open_url(url)`, `press("back"|"home"|"recents"|"enter"|"hide_keyboard")`
- `wait(ms)`, `wait_for_text(text, timeoutMs?)`, `ask_human(reason)`, `log(value)`, `complete(success, message)`
- `lower`, `upper`, `contains`, `len`

Language: `let`/`const`, assignments, `++`/`--`, `if`/`else`, `for`, `while`, `break`/`continue`, `return`, arrays/indexing/`.length`, arithmetic, comparisons, `&& || !`, ternary.

## Connection and tuning

- `OCTODROID_URL` / `OCTODROID_TOKEN` override saved pairing.
- `OCTODROID_LLM_KEY` / `OPENAI_API_KEY`, `OCTODROID_LLM_URL` / `OPENAI_BASE_URL`, `OCTODROID_LLM_MODEL` / `OPENAI_MODEL` configure the model.
- `OCTODROID_TIMEOUT_SECS` sets CLI HTTP timeout (default 300).
- Tasks/trajectories live under `~/.octodroid_tasks` (`OCTODROID_TASKS_DIR` override).
