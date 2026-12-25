---
name: octodroid-android-control
description: AndroidControl-inspired deterministic actions, fast OCR, and live screen reading for Octodroid Desktop.
---

# Octodroid AndroidControl skill

This reference mirrors the **AndroidControl deterministic actions** built into Octodroid
Desktop (`Skills → AndroidControl deterministic actions`). It is based on Google's public
AndroidControl research: reason from an accessibility tree plus OCR/screen observations,
plan subgoals with observable `done_when` conditions, emit deterministic actions from a fresh
observation, and verify the resulting screen before continuing.

## Observations

- `/snapshot` returns the accessibility tree and a screenshot in one round trip; the desktop
  sidebar streams phone frames live while the agent runs.
- The phone's fast on-device ML Kit OCR (`tier2=1`) adds OCR text nodes when the tree is
  sparse or fast OCR is enabled. OCR nodes look like `[14] TextView "Sign in" [ocr 0.85]`.
- Prefer accessibility labels, resource ids, and OCR text over coordinates. Node ids change
  after every action — never reuse old ids after the tree changes.
- The runtime re-observes after effectful actions. Call `look` when the screen is missing,
  unclear, or you need forced OCR (`mode="ocr"`). Indexed targets (`#12`) carry the
  observation `snapshotId`; the bridge rejects them as `stale_snapshot` if the screen changed.

## Action space → `actions` tool

Call `actions` with the exact deterministic sequence needed from the fresh observation —
there is no hidden per-call maximum. Consecutive device actions run fail-fast in one `/act`
request; split the list when a later step depends on UI you have not seen yet.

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

1. Plan with `set_plan`: concrete subgoals, each with an observable `done_when` condition.
2. Read the fresh observation (accessibility tree + fast OCR nodes + optional Set-of-Mark
   screenshot).
3. Call `actions` with the deterministic sequence needed from that observation, or a typed
   host tool (`download_file`, `install_apk`, `list_packages`, `app_info`, allowlisted
   `android_shell`).
4. Use `note` for durable facts. The runtime re-observes after effectful calls; update the
   plan as subgoals complete. A progress guard warns then stops repeated no-change loops.
5. Call `complete(true, "concise result")` when done, or `complete(false, "reason")` /
   `{"action":"ask_human","reason":"..."}` if blocked. Completion is verified against the
   current screen. No arbitrary scripts or code execution are used.

## Safe automation

- The desktop runtime `SafetyGate` routes risky, irreversible, or ambiguous actions to one
  approval card. Never try to bypass it or add approval flags yourself.
- Payments, destructive deletes, and mutating ADB shell commands always need one explicit
  confirmation, even when the goal mentions them.
- Explicit user goals authorize ordinary reversible sends/posts/installs; ask via
  `ask_human` for unclear third parties, unknown APKs, or account/security settings.
- Read system dialogs before dismissing or accepting them.
- If an action fails twice for the same reason, stop, report what you see, and ask for help.
- Never print API keys, pairing tokens, or secrets in messages.
