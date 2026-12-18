<p align="center">
  <img src="docs/assets/octodroid-icon.svg" width="84" height="84" alt="Octodroid icon" />
</p>

<h1 align="center">Octodroid</h1>

<p align="center">
  <strong>Control any Android device from your terminal — no ADB required in the loop, no MCP, no cloud device farm.</strong>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache_2.0-blue.svg" alt="License: Apache 2.0" /></a>
  <img src="https://img.shields.io/badge/Platform-Android-3DDC84?logo=android&logoColor=white" alt="Platform: Android" />
  <img src="https://img.shields.io/badge/CLI-Rust-000000?logo=rust&logoColor=white" alt="CLI: Rust" />
  <a href="https://github.com/theajmalrazaq/octodroid/releases"><img src="https://img.shields.io/github/v/release/theajmalrazaq/octodroid?include_prereleases&label=Release" alt="GitHub Release" /></a>
  <a href="https://github.com/theajmalrazaq/octodroid/stargazers"><img src="https://img.shields.io/github/stars/theajmalrazaq/octodroid?style=flat" alt="GitHub Stars" /></a>
</p>

Octodroid is an open-source, local-first Android automation layer built for AI agents and developers. It pairs a lightweight on-device `AccessibilityService` app with a native Rust CLI so agents can inspect the live UI tree, batch actions, wait for UI changes, and recover from failures using ordinary shell commands.

---

## What is this project?

Most Android automation stacks were built either for QA test suites (heavy WebDriver servers, USB/ADB cables) or as vision-only wrappers (sending a screenshot to a multimodal LLM on every single tap).

Octodroid takes a different approach:

- **Native Rust CLI (`octodroid`)** for Linux and macOS — no Python runtime, Node server, or MCP schema bloat.
- **On-device Android app** using `AccessibilityService` — reads the real UI hierarchy and dispatches taps, text input, scrolling, and gestures directly on the phone.
- **Batched, agent-native step scripts** — run multi-step flows (`launch`, `click`, `fill`, `wait_for`, `capture`) in a single CLI call instead of one model round trip per tap.
- **Works on any Android, anywhere** — runs on physical phones, local emulators, or cloud/server-hosted Android instances; Wi-Fi, USB forward, or built-in **public HTTPS tunnel** mode gives you a public URL that works from anywhere.
- **Multi-device & QA ready** — pair multiple phones (`--device <name>`), run parallel QA test suites (`octodroid test`) with assertions, JUnit XML / HTML reports, and failure screenshots.
- **Optional ADB helpers** — `octodroid adb` handles APK install, permission grants, `pm clear`, logcat, and one-shot `setup` without putting ADB in the automation loop.
- **Free and open source (Apache 2.0)** — no hosted service, no per-action fee, and no API key required for the automation layer itself.

---

## How it works

<p align="center">
  <img src="docs/assets/architecture.jpg" alt="Octodroid architecture diagram" width="100%" />
</p>

1. **Observe** — The Android app reads the active window's accessibility tree. The CLI fetches either a compact viewport tree (`dump`) or the full annotated tree (`ui`).
2. **Resolve** — Selectors match by text, resource ID, node ID, or spatial relationships (`edit:below:Email`). Fuzzy `smart_*` steps and `find` handle unfamiliar screens.
3. **Act** — Actions execute on-device through `AccessibilityService`. Event-driven settling waits for the UI to stop changing instead of relying on fixed `sleep` delays.
4. **Verify** — The app returns a structural diff of what changed (`+added ~changed -removed`). The CLI can wait on labels, extract values with regex, or retry with bounded recovery (`--recover`).
5. **Hand off** — When the flow hits a CAPTCHA, 2FA prompt, login, or payment screen, the phone displays a **Resume** overlay and pauses for the human before the agent continues.

**Key design choice:** Octodroid reads the **accessibility tree**, not screenshots, in its normal loop. Avoiding screenshot encoding, upload, and vision-model inference on every step is what makes it fast, deterministic, and cheap. When an app has a poor accessibility tree (games, canvas, some WebViews), it can still fall back to coordinates, screenshots (`--grid` / `--som`), or on-device OCR/CNN (`--tier2`).

---

## Competitor comparison

> Pricing and performance vary by vendor plan, device, app complexity, and network. The table below compares architectural trade-offs and cost/speed models across categories.

| Solution | Control & stack | Setup & device ops | Pricing model | Speed & latency profile | How it handles games & canvas |
|---|---|---|---|---|---|
| **Octodroid** | On-device `AccessibilityService` + native Rust CLI | Works on **any** Android (physical phone, local emulator, or cloud/server Android) via Wi-Fi, USB, or built-in **public HTTPS link**; optional `adb` helpers | **Free & OSS ($0/action)**; only your own phone/emulator + LLM | **Fastest local loop:** keep-alive HTTP, batched `do` steps, event-driven settle, no VLM per step | Hybrid fallback: `screenshot --grid --som`, Tesseract `ocr`, `--tier2` on-device OCR+CNN, `tap_pct`/`drag_pct` |
| **DroidRun / Mobilerun** | Python agent SDK + Portal APK + ADB (or Mobilerun Cloud) | `pip install mobilerun` + ADB + Portal APK (local), or cloud API key | **Open-core:** free OSS locally; Mobilerun Cloud starts ~$20/mo (~$0.03/min Android, ~$0.09/min iPhone) | **Moderate:** Python LLM agent loop + per-step reasoning | Switches from accessibility tree to vision-only screenshot + VLM coordinate mode |
| **Open-AutoGLM / PhoneAgent** | Purpose-built mobile VLM (e.g. `AutoGLM-Phone-9B`) + Python + ADB | Python host + ADB + local GPU or model API | **Free OSS** + GPU compute / API token costs | **Moderate-slow:** VLM inference on screenshot at every step | End-to-end VLM reads raw pixels directly and outputs `(x, y)` taps/swipes |
| **UI-TARS** *(ByteDance)* | Native end-to-end GUI grounding VLM | Model weights / inference server + device bridge (ADB/OS) | **Free OSS weights** + GPU / API inference cost | **Moderate-slow:** VLM perception + System-2 reflection per step | Native pixel-to-action grounding: predicts coordinates & drag paths directly from game frames |
| **Mobile-Agent v3 / E** *(Alibaba)* | Modular multi-agent Python framework + MCP + ADB | Python env + ADB + VLM/LLM API keys | **Free OSS** + multimodal LLM API costs | **Slowest:** multi-agent (perception, planning, reflection) VLM calls per step | Uses VLM + OCR + OmniParser-style visual grounding on raw screenshots |
| **Maestro / Appium** | Declarative YAML (Maestro) or WebDriver (Appium) over ADB/IDB | CLI/JDK (Maestro) or Appium server + drivers + ADB | **Free OSS** (paid Maestro Cloud / BrowserStack / Sauce Labs) | **Fast for fixed QA scripts**, ADB/WebDriver-bound; not an autonomous agent | Coordinate taps/swipes or image-matching plugins (brittle on dynamic game frames) |

### Pricing, speed, and practical differences

- **Pricing:** Octodroid has **$0 automation cost**. Unlike Mobilerun Cloud (~$20+/mo or ~$0.03–$0.09/min) or cloud device farms, there are no per-minute device fees—and unlike pure VLM agents (**UI-TARS**, **AutoGLM**, **Mobile-Agent**), you don't pay GPU or vision-token costs on every normal UI step.
- **Speed & token efficiency:** Octodroid is a compiled **Rust** binary over a persistent keep-alive connection with **batched `do` steps** and event-driven settling. A 5-step form runs in one CLI call with a compact structural diff, instead of 5 separate Python/ADB/VLM round trips.
- **QA & multi-device:** Octodroid includes named multi-device profiles (`--device`), parallel suite execution (`octodroid test --all-devices`), UI assertions (`assert_visible`, `assert_gone`, `assert_text`), JUnit XML / HTML reports, and failure screenshots—plus optional `octodroid adb` commands for APK installation, runtime permission grants, and app data resets (`pm clear`).
- **Determinism & privacy:** Resource IDs, structural diffs, and spatial selectors (`edit:below:Email`) are repeatable and testable. In Wi-Fi mode, the UI tree never leaves your local network unless you explicitly invoke `screenshot` or pass data to a remote model.

### How modern agents handle games & Canvas UIs

Game engines (Unity, Unreal, OpenGL/Skia, some Flutter/WebGL views) render to a single GPU surface, so Android's `AccessibilityService` only sees one empty container node. Modern frameworks handle this in three ways:

1. **End-to-end vision grounding (UI-TARS, AutoGLM):** Skip the accessibility tree entirely and feed raw screenshots to a VLM fine-tuned on GUI/game trajectories, predicting direct `(x, y)` taps and drag vectors.
2. **Object detection + Set-of-Mark (OmniParser, Mobile-Agent):** Run a YOLO-style UI detector to box unlabeled icons/joysticks, caption each crop, and overlay numbered `#id` tags + coordinate grids for the LLM.
3. **Hybrid fallback (Octodroid, DroidRun):** Use the fast accessibility tree for standard apps, and fall back to pixels only when needed—Octodroid provides `ui --tier2` (on-device OCR + CNN icon detection), `screenshot --grid --som`, host `ocr`, and `tap_pct`/`drag_pct` gestures.

- **Remaining gaps:** Android only (no iOS, unlike DroidRun/Maestro/Appium); Octodroid doesn't sell hosted hardware itself (you run it on your own phone, local emulator, or any cloud Android server); real-time action games still favor dedicated continuous-vision loops over turn-based CLI steps.

---

## Documentation & License

- [Quick Start & Build Guide](docs/QUICKSTART.md) — install APK, pair CLI, run your first commands, build from source
- [CLI Reference](docs/CLI.md) — full command list, step DSL, selectors, flags, and troubleshooting
- [Agent Skill](skills/octodroid/SKILL.md) — operating instructions for AI coding agents
- **License:** Apache License 2.0 ([LICENSE](LICENSE), [NOTICE](NOTICE))
