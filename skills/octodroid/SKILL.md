---
name: octodroid
description: Control an Android phone via the single `octodroid do` CLI command. Use for any Android UI interaction, app launch, navigation, or screen read. Zero LLM keys, zero MCP tool bloat.
---

# Octodroid

Use `octodroid do "<code>"` as the primary command. It runs 1–5 complete steps on the phone via OctoScript and returns `{ok, error, failedStatement, logs, actions, screen}` in **one** call (compact screen/diff included).

- Skip `dump` when the target label is obvious: `click("Display")`, `fill("Search", "wifi")`, and `scroll_to("About")` resolve at runtime on the device.
- Only call `octodroid dump` when you truly need to inspect an unknown screen, and `octodroid screenshot` only for canvas/image-only UIs.
- Use `octodroid do --batch "..."` to send consecutive taps/fills in one `/act` request.

## Examples

```bash
octodroid do 'launch("Settings"); click("Display");'
octodroid do 'fill("Search", "wifi"); press("enter");'
octodroid do 'for (const t of ["Display", "Brightness"]) { const id = find(t); if (id) { click(id); break; } }'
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
