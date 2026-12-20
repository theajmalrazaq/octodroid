<p align="center">
  <img src="docs/assets/octodroid-icon.svg" width="84" height="84" alt="Octodroid icon" />
</p>

<h1 align="center">Octodroid</h1>

<p align="center">
  <strong>Give your coding agent an Android phone: an accessibility-tree-first CLI with a small on-device bridge. ADB is optional, for setup and helper commands only.</strong>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache_2.0-blue.svg" alt="License: Apache 2.0" /></a>
  <img src="https://img.shields.io/badge/Platform-Android-3DDC84?logo=android&logoColor=white" alt="Platform: Android" />
  <img src="https://img.shields.io/badge/CLI-Rust-000000?logo=rust&logoColor=white" alt="CLI: Rust" />
  <a href="https://github.com/theajmalrazaq/octodroid/releases"><img src="https://img.shields.io/github/v/release/theajmalrazaq/octodroid?include_prereleases&label=Release" alt="GitHub Release" /></a>
  <a href="https://github.com/theajmalrazaq/octodroid/stargazers"><img src="https://img.shields.io/github/stars/theajmalrazaq/octodroid?style=flat" alt="GitHub Stars" /></a>
</p>

Octodroid is an open-source, local-first Android automation layer built for AI agents and developers. It pairs a lightweight on-device `AccessibilityService` app with a native Rust CLI so agents can inspect the live UI tree, run batched steps, wait for UI changes, and recover from failures using ordinary shell commands.

---

## What is this project?

Most Android automation stacks were built either for QA test suites (WebDriver servers, USB/ADB cables) or as vision-only wrappers (sending a screenshot to a multimodal LLM on every tap).

Octodroid focuses on a narrow, agent-friendly toolchain:

- **Native Rust CLI (`octodroid`)** for Linux and macOS — no Python runtime, Node server, or MCP schema bloat.
- **On-device Android app** using `AccessibilityService` — reads the accessibility hierarchy and dispatches taps, text input, scrolling, and gestures directly on the phone.
- **Batched, guarded step scripts** — send multi-step flows (`launch`, `click`, `fill`, `wait_for`, `capture`, postconditions) in a single CLI call instead of one model round trip per tap.
- **LLM-driven Code Mode agent loop (`octodroid task`)** — each model turn emits a small OctoScript program (loops, conditionals, observations and device calls such as `ui()`, `find()`, `click(index)`, `fill(index,text)`, `wait_for_text()`, `complete()`) so many steps execute per LLM call with no fuzzy selector guessing. Successful runs are compiled into versioned replay skills; the next matching task replays with **0 LLM calls** and falls back to the agent only if replay fails. Tasks and trajectories persist under `~/.octodroid_tasks` and are managed with `octodroid tasks`; agents call the CLI directly.
- **Works with physical phones, emulators, or hosted Android instances** over Wi-Fi, USB port forwarding, or an optional public HTTPS tunnel.
- **Multi-device & QA ready** — named device profiles (`--device <name>`), a QA suite runner (`octodroid test`) with assertions, JUnit XML / HTML reports, and failure screenshots.
- **Security controls** — per-device pairing tokens, constant-time auth on every bridge route, app allowlists (global + per-token), rate limits, an audit log, and an on-phone **Deny / Allow** safety confirmation for payment, send/publish, and install actions.
- **Optional ADB helpers** — `octodroid adb` handles APK install, permission grants, `pm clear`, logcat, and one-shot `setup`. The normal observe/act loop does not use ADB.
- **Free and open source (Apache 2.0)** — the automation layer has no per-action fee and no hosted service. You still pay for your own device/emulator and any LLM or model usage you add on top.

---

## How it works

<p align="center">
  <img src="docs/assets/architecture.jpg" alt="Octodroid architecture diagram" width="100%" />
</p>

1. **Observe** — The Android app reads the active window's accessibility tree. The CLI fetches either a compact viewport tree (`dump`) or the full annotated tree (`ui`).
2. **Resolve** — `octodroid task` observes the fresh indexed tree each step and lets the model pick an exact node index; deterministic scripts use exact selectors (`#id`, resource ID, exact label), and failed lookups return ranked diagnostics.
3. **Act** — Actions execute on-device through `AccessibilityService`. Event-driven settling waits for the UI to stop changing instead of relying only on fixed `sleep` delays.
4. **Verify** — The app returns a structural diff of what changed (`+added ~changed -removed`). The CLI can wait on labels, extract values with regex, or stop with a precise diff so the caller can recover.
5. **Hand off** — When a flow hits a CAPTCHA, 2FA prompt, or login screen, the phone displays a **Resume** overlay and pauses for the human before the agent continues. Payment, send/publish, and install actions are intercepted by the on-device SafetyGate and require an explicit **Allow** (or **Deny** / timeout) on the phone first.

**Key design choice:** Octodroid reads the **accessibility tree**, not screenshots, in its normal loop. That avoids screenshot encoding, upload, and vision-model inference on ordinary UI steps. When an app has a poor accessibility tree (games, canvas, some WebViews), it can fall back to coordinates, screenshots (`--grid` / `--som`), host Tesseract OCR, or on-device OCR/CNN (`--tier2`).

---

## How it compares

DroidRun / Mobilerun already uses the same core idea: an on-device Portal APK with an accessibility service, with the accessibility tree as the default and screenshots optional. Octodroid is not the first or only project with that architecture. See the [Mobilerun README](https://raw.githubusercontent.com/droidrun/mobilerun/main/README.md) and [Android connection docs](https://docs.mobilerun.ai/guides/connect-android).

What is different here:

- A single compiled **Rust** CLI instead of a Python agent framework, and no MCP server required.
- **Guarded step scripts** with postconditions and control flow, so a coding agent can carry many steps in one call and stop only on a surprise.
- A **multi-device QA runner** and an optional **HTTPS tunnel**.
- The project is positioned as a **tool that coding agents call** (Claude Code, Codex, etc.), not as another LLM agent framework.

| Solution | Control & stack | Setup & device ops | Cost model | Loop style | Games & canvas |
|---|---|---|---|---|---|
| **Octodroid** | On-device `AccessibilityService` + native Rust CLI | Physical phone, emulator, or hosted Android over Wi-Fi/USB/tunnel; optional `adb` helpers | Apache-2.0 OSS; no per-action fee; device and LLM costs are yours | Accessibility-tree observation, batched `do` steps, event-driven settle | Coordinate taps, `screenshot --grid --som`, host OCR, optional `--tier2` on-device OCR/CNN |
| **DroidRun / Mobilerun** | Python agent SDK + Portal APK + ADB (or Mobilerun Cloud) | `pip install mobilerun` + ADB + Portal APK, or cloud API key | Open-core; cloud plan pricing is set by the vendor (check their site) | Python agent loop; accessibility tree default, vision optional | Switches to screenshot + VLM coordinate mode |
| **Open-AutoGLM / PhoneAgent** | Purpose-built mobile VLM + Python + ADB | Python host + ADB + local GPU or model API | OSS model + GPU/API costs | VLM inference on screenshots | End-to-end VLM predicts `(x, y)` taps/swipes |
| **UI-TARS** *(ByteDance)* | End-to-end GUI grounding VLM | Model weights/inference server + device bridge | OSS weights + GPU/API costs | VLM perception and reflection | Native pixel-to-action grounding |
| **Mobile-Agent v3 / E** *(Alibaba)* | Multi-agent Python framework + MCP + ADB | Python env + ADB + VLM/LLM API keys | OSS framework + multimodal API costs | Multi-agent VLM calls | VLM + OCR + visual grounding on screenshots |
| **Maestro / Appium** | Declarative YAML (Maestro) or WebDriver (Appium) over ADB/IDB | CLI/JDK (Maestro) or Appium server + drivers + ADB | OSS; paid cloud offerings are vendor-priced | Fixed QA scripts | Coordinate taps/swipes or image matching |

Performance and pricing are deliberately not ranked here: Octodroid has not yet published a reproducible benchmark against these tools, and competitor pricing/performance changes by plan and hardware. Check each vendor's official pricing page and benchmark your own tasks.

### Pricing and token costs

Octodroid's automation layer has **no per-action or per-minute fee**. Your real costs are the Android device or emulator and any LLM tokens your agent uses. Accessibility-tree steps avoid sending a screenshot to a vision model on every tap, but tree text still consumes tokens. Pure VLM agents pay vision-token/GPU costs for screenshot inference; cloud device services charge for hosted devices. Compare those directly on the vendors' current pricing pages.

### QA and multi-device

Octodroid includes named multi-device profiles (`--device`), parallel suite execution (`octodroid test --all-devices`), UI assertions (`assert_visible`, `assert_gone`, `assert_text`), JUnit XML / HTML reports, and failure screenshots, plus optional `octodroid adb` commands for APK installation, runtime permission grants, and app data resets (`pm clear`). QA cases can replay compiled skills or Maestro YAML flows (`"flow": "flows/login.yaml"`) with **0 LLM calls** and assertions; `--heal` (LLM) or `--fallback-cmd` adds bounded step-level repair on replay failure (only verified full passes commit new skill versions/heal history and are reported as `healed`), while `--no-heal` runs strictly. Maestro-style YAML can be exported, imported (`octodroid import`), or run directly with `octodroid flow`, including `--out`/`--update` to write back a repaired flow.

### Determinism and privacy

Resource IDs, structural diffs, and exact selectors are repeatable and testable. `octodroid compile` saves repeatable flows with parameters, state fingerprints, and weighted locators; `octodroid replay` runs them without an LLM, auto-dismisses dialogs, and stops with a machine-readable handoff when a step fails (bounded repair is opt-in, and only a fully verified recovery commits a new skill version with heal history). Compiled flows import/export Maestro-style YAML, and `octodroid flow flow.yaml [--heal]` runs Maestro flows natively through Octodroid's accessibility bridge with guarded replay and verified step-level healing (no JVM/Maestro server required). In Wi-Fi mode, the UI tree stays on your local network unless you explicitly invoke `screenshot` or send data to a remote model.

### Security and safety

Every bridge request requires a per-device pairing token (`Authorization: Bearer ...`). `octodroid tokens` manages additional scoped tokens, rotation, and revocation; `octodroid scope` sets the device-wide app allowlist (intersected with any per-token allowlist); `octodroid audit` reads the on-device audit log. Requests and action batches are rate-limited (`429` + `Retry-After` on excess), and auth failures are logged. `octodroid tokens rotate` updates the saved CLI profile and never logs raw secrets; `tokens list` returns metadata only.

Risky actions are never silently executed: the on-device `SafetyGate` asks the human on the phone with a **Deny / Allow** overlay before clicking payment/purchase/checkout, send/post/publish/submit, or install/update/uninstall controls; before clicks in payment/banking apps; before coordinate taps or Enter in messaging apps; before `.apk`, `mailto:`, or `sms:` URLs; and before launching an app store/installer. Confirmation times out to deny after ~120 seconds. Ordinary navigation, search, and typing are not gated.

```bash
octodroid tokens list
octodroid tokens create laptop --app com.android.settings --app com.android.chrome
octodroid tokens rotate
octodroid scope set com.android.settings com.android.chrome   # or: octodroid scope clear
octodroid audit --since 0 --limit 50
```

Security logic is covered by JVM unit tests (`SecurityTest.kt`) and Rust CLI tests. Live-device verification of the Allow/Deny overlay, tunnel authentication, rotation, scope, and rate-limit behavior has not been published yet; verify it on your own phone before relying on it for untrusted agents. Details: [CLI Reference — Security and safety](docs/CLI.md#security-and-safety).

### Benchmarks

`octodroid bench` runs a fixed task suite (`benchmarks/settings_tasks.json`, or your own with `--tasks`) and prints per-task **LLM calls, prompt/completion tokens, steps, wall-clock (`wallMs`), LLM wait (`llmMs`), device time (`deviceMs = wallMs - llmMs`), and success**. Deterministic Octodroid execution uses **0 LLM calls and 0 model tokens** by construction; `--agent-cmd` measures an external LLM agent/planner on the same tasks (parse `llmMs` so `deviceMs` removes AI response wait), and `--compare baseline.json` prints before/after deltas including device time.

```bash
octodroid bench --list
octodroid bench --format markdown --label before --save before.json
octodroid bench --format markdown --compare before.json --label after
```

#### Measured run (2026-12-19)

Same fixed 3-task Settings suite, one run each, non-destructive:

- **Octodroid:** local Android 15 (API 35) emulator, x86_64 KVM, 720×1280 / 320 dpi, SwiftShader software GPU; deterministic guarded scripts (`octodroid bench`, no model in the loop), so `llmMs = 0` and `deviceMs = wallMs`.
- **Mobilerun Cloud:** Android cloud phone (Android 15), agent model `mobilerun/mobile-agent-fast`, vision off; one `run_task` per task, issued sequentially through the Mobilerun MCP. Wall-clock = `claimedAt` → `finishedAt` from task summaries; LLM calls/tokens summed from `usage` in `GET /tasks/{id}/trajectory`; credits from `creditsUsed`. Its summary exposes only total wall-clock, which includes its own model calls.

| Task | Octodroid | Steps | Wall = Device (ms) | LLM calls | Tokens | Mobilerun | Steps | Wall incl. its LLM (ms) | LLM calls | Tokens |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `settings_launch` | pass | 1 | 15690 | 0 | 0 | pass | 4 | 20439 | 4 | 21320 |
| `settings_wifi` | pass | 3 | 4495 | 0 | 0 | pass | 3 | 11643 | 3 | 19603 |
| `settings_search_about` | pass | 6 | 12260 | 0 | 0 | pass | 7 | 27737 | 7 | 42737 |
| **Total** | **3/3** | **10** | **32445** | **0** | **0** | **3/3** | **14** | **59819** | **14** | **83660** |

Mobilerun token totals are 82,413 prompt + 1,247 completion tokens; credits used were 2.05 / 1.78 / 3.28 (7.11 total). Mobilerun task IDs: `3ca70023-825d-4689-b834-bf23a0f96cad` (launch), `2a350d85-0baf-48d2-917c-544bc1cff790` (Wi-Fi), `6f859d8d-43df-4d35-b15c-2baae9ad71e8` (search About phone).

**LLM-agent measurement without AI response wait:** the real-model `octodroid task` run for Settings search → About emulated device → Android 15 used free provider model `deepseek/deepseek-v4.1-flash-1214-free` on the same API 35 emulator:

| Run | Model turns | Actions | Tokens | Wall (ms) | LLM wait (ms) | Device (ms, no AI wait) |
|---|---:|---:|---:|---:|---:|---:|
| Code Mode first run (LLM) | 4 | 2 | 16972 | 106381 | 101831 | 4550 |
| Replay compiled skill (`Open Settings`) | 0 | 2 | 0 | 1913 | 0 | 1913 |

The LLM provider wait was 95.7% of the first run; actual device/CLI work was **4.55 s**. Mobilerun's task summary only exposes total wall-clock including its own model calls, so its non-LLM execution time cannot be separated from the published API data; future `--agent-cmd` comparisons can use `deviceMs` to compare execution time without AI response wait.

**Caveats:** Octodroid ran on a local software-rendered emulator and Mobilerun ran on a cloud device, so wall-clock is not apples-to-apples; the Mobilerun agent makes one model call per action step while Octodroid's deterministic scripts make none. This is one small run; more tasks, repeated runs, physical phones and other competitors (UI-TARS, Mobile-Agent, Maestro/Appium) are still unverified.

### Games and canvas UIs

Game engines (Unity, Unreal, OpenGL/Skia, some Flutter/WebGL views) render to a single GPU surface, so Android's `AccessibilityService` may see only an empty container node. Approaches in this space:

1. **End-to-end vision grounding (UI-TARS, AutoGLM):** feed raw screenshots to a VLM fine-tuned on GUI/game trajectories.
2. **Object detection + Set-of-Mark (OmniParser, Mobile-Agent):** run a detector to box unlabeled icons, caption crops, and overlay numbered tags/coordinate grids.
3. **Hybrid fallback (Octodroid, DroidRun):** use the accessibility tree for standard apps and pixels only when needed. Octodroid provides `ui --tier2` (on-device OCR plus optional CNN icon detection), `screenshot --grid --som`, host `ocr`, and `tap_pct`/`drag_pct` gestures.

**Optional model licence:** the CNN icon detector used by `--tier2` is Microsoft OmniParser's `icon_detect`, which is **AGPL-3.0** and is **not bundled** with Octodroid. `mobile/scripts/fetch-icon-detect.sh` downloads it only if you opt in. See [NOTICE](NOTICE). Without it, `--tier2` still runs on-device OCR and reports CNN status as `not_installed`.

**Canvas selectors and honest limits:** `img:<name>` (templates taught with `octodroid learn --app <pkg> --crop <name> --rect ...`), `ocr:"text"`, `px:<x>,<y>=<#RRGGBB>`, and `region:changed` let guarded flows target sparse/opaque screens without per-step LLM calls. Templates are fixed-scale grayscale crops (no rotation/scale invariance; crop tightly around distinctive content, since background-heavy crops can false-match), region diffs use a coarse 16×16 luma grid, and screenshot capture uses the Android 11+ `AccessibilityService.takeScreenshot` API (MediaProjection mode was removed; consecutive capture calls are retried briefly because the API is rate-limited). Real frame rates have not been benchmarked here; motion blur and rapid camera/UI changes break these heuristics, so turn-based, menu-driven, puzzle/idle games and mostly-static opaque UIs fit best. Fast action games, twitch shooters, and 3D scenes with rapid rotation still favor dedicated continuous-vision loops.

**Known gaps:** Android only (no iOS). Octodroid does not sell hosted hardware.

---

## Documentation & License

- [Quick Start & Build Guide](docs/QUICKSTART.md) — install APK, pair CLI, run your first commands, build from source
- [CLI Reference](docs/CLI.md) — full command list, step DSL, selectors, flags, and troubleshooting
- [Agent Skill](skills/octodroid/SKILL.md) — operating instructions for AI coding agents
- **License:** Apache License 2.0 ([LICENSE](LICENSE), [NOTICE](NOTICE))
