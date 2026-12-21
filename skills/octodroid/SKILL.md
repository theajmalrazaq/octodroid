---
name: octodroid-android-control
description: AndroidControl-inspired deterministic actions, fast OCR, and live screen reading for Octodroid Desktop.
---

# Octodroid AndroidControl skill

This reference mirrors the **AndroidControl deterministic actions** built into Octodroid
Desktop (`Skills → AndroidControl deterministic actions`). It is based on Google's public
AndroidControl research: reason from an accessibility tree plus OCR/screen observations,
emit a short deterministic action batch, and verify the resulting screen before continuing.

## Observations

- `/snapshot` returns the accessibility tree and a screenshot in one round trip; the desktop
  sidebar streams phone frames live while the agent runs.
- The phone's fast on-device ML Kit OCR (`tier2=1`) adds OCR text nodes when the tree is
  sparse or fast OCR is enabled. OCR nodes look like `[14] TextView "Sign in" [ocr 0.85]`.
- Prefer accessibility labels, resource ids, and OCR text over coordinates. Node ids change
  after every action — never reuse old ids after the tree changes.
- Call the `look` tool for a fresh full-screen/OCR observation whenever a diff is unclear.

## Action space → `actions` tool

Call `actions` with a JSON array of 1–5 actions (max 8). Batches run fail-fast in one
batched `/act` request.

| AndroidControl | `actions` JSON |
| --- | --- |
| CLICK | `{"action":"click","target":"#12"}` or `{"action":"click","target":"Display"}` |
| LONG_PRESS | `{"action":"long_press","target":"#12"}` |
| SCROLL | `{"action":"scroll","direction":"down"}` / `{"action":"scroll_to","target":"About"}` |
| OPEN_APP | `{"action":"open_app","target":"Settings"}` |
| INPUT_TEXT | `{"action":"input_text","target":"Search","text":"wifi"}` |
| NAVIGATE_HOME | `{"action":"navigate_home"}` |
| NAVIGATE_BACK | `{"action":"navigate_back"}` |
| WAIT | `{"action":"wait","timeout_ms":500}` / `{"action":"wait_for_text","target":"Save"}` |

Extra deterministic helpers: `press` (`enter`/`back`/`home`/`recents`/`hide_keyboard`),
`wait_gone`, `open_url`, `tap` (`x`/`y`/`percent`), `drag` (`path`/`duration_ms`),
`dismiss`, and `ask_human` (`reason`). Selectors accept node indices (`#12`), labels,
resource ids (`id:search`), OCR text (`ocr:Sign in`), and spatial forms
(`edit:below:Email`).

## Agent loop

1. Read the observation/diff (accessibility tree + fast OCR nodes).
2. Pick one small, verifiable next goal.
3. Call `actions` with the deterministic action list.
4. Verify the returned screen diff; call `look` if something is unexpected.
5. Call `complete(true, "concise result")` when done, or `complete(false, "reason")` /
   `{"action":"ask_human","reason":"..."}` if blocked.

## Safe automation

- Never confirm payments, purchases, money transfers, or subscription checkouts.
- Never send messages/emails/posts or submit third-party forms without explicit user
  instruction in the current task.
- Never install apps, accept unknown APKs, or change account/security settings without
  asking a human.
- Read system dialogs before dismissing or accepting them.
- If an action fails twice for the same reason, stop, report what you see, and ask for help.
- Never print API keys or pairing tokens in messages.
