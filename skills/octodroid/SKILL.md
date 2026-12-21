---
name: octodroid
description: Control any Android app via the single `octodroid do` CLI command. Zero LLM keys, zero MCP tool bloat, zero per-app skills.
---

# Octodroid

Use `octodroid do "<code>"` to run 1–5 complete steps on the phone via OctoScript and get `{ok, error, failedStatement, logs, actions, screen}` in **one** call (compact screen/diff included).

- Skip `dump` when the target label is obvious: `click("Display")`, `fill("Search", "wifi")`, and `scroll_to("About")` resolve at runtime on the device.
- Only call `octodroid dump` on an unknown screen, and `octodroid snapshot [path] [--grid] [--som] [--tier2]` (atomic screen + JPEG in one call) when the accessibility tree is sparse (games, canvas, heavy WebViews).
- Use `octodroid do --batch "..."` to group consecutive taps/fills into one `/act` request, and `--timeout-ms N` to override the 20s script deadline.
- Every action log includes `code` (`ok`, `not_found`, `timeout`, `scroll_failed`, `security_blocked`, `device_error`, `skipped`); scripts abort after 2 consecutive failed actions unless handled (`if (!click("A")) { click("B"); }`).

## Universal UI patterns (works on any app)

- **Search beats scrolling:** look for a Search icon/field before scrolling long lists.
- **Lists:** use `scroll_to("Target", "down")`; on `scroll_failed reason=end_of_list|no_change`, read `visible=[...]` and try the opposite direction, search, or a different tab.
- **Forms:** fill visible fields, check the returned `screen` for `Save`/`Done`/`OK`, and use `press("hide_keyboard")` if the button is covered.
- **Dialogs & popups:** dismiss benign banners (`Not now`, `Stay on web`); call `ask_human(reason)` for login, CAPTCHA, 2FA, permissions, payments, sends, or deletes.
- **Unknown screens:** check `octodroid apps` to find package/app names, and `press("back")` to recover from dead ends.

## Examples

```bash
octodroid do 'launch("Settings"); click("Display");'
octodroid do 'fill("Search", "wifi"); press("enter");'
octodroid do 'for (const t of ["Save", "Done", "OK"]) { const id = find(t); if (id) { click(id); break; } }'
octodroid do 'let tries = 0; while (tries < 3) { tries++; if (find("OK")) { click("OK"); break; } wait(300); }'
octodroid do 'scroll_to("About", "down"); log(`opened screen`);'
```

## Builtins

- `launch(app)`, `open_url(url)`, `press("back"|"home"|"recents"|"enter"|"hide_keyboard")`
- `click(label_or_id)`, `long_click(label_or_id)`, `fill(label_or_id, text)`
- `scroll("up"|"down")`, `scroll_to(label, "up"|"down"?)`, `tap(x, y)`, `tap_pct(x, y)`, `drag(x1, y1, x2, y2, ms?)`
- `find(label)`, `find_all(label)`, `ui()`/`observe()`, `wait(ms)`, `wait_for_text(text, timeoutMs?)`, `log(val)`, `ask_human(reason)`
- Syntax: `let`/`const`, `if`/`else`, `for`, `for...of`, `for...in`, `while`, `break`/`continue`, template strings `` `${x}` ``, `.length`/`.push`/`.includes`/`.indexOf`/`.slice`/`.join`/`.toLowerCase`/`.trim` (no closures/arrows).

## Safety

Never bypass phone-side prompts. Use `ask_human(reason)` before payments, sends, deletes, installs, logins, or permission grants.
