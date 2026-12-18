# Octodroid

**Control a real Android phone from your terminal — no ADB, no MCP, no cloud device farm.**

Octodroid is an open-source, local-first Android automation layer built for AI agents and developers. It pairs a lightweight on-device `AccessibilityService` app with a native Rust CLI so agents can inspect the live UI tree, batch actions, wait for UI changes, and recover from failures using ordinary shell commands.

---

## What is this project?

Most Android automation stacks were built either for QA test suites (heavy WebDriver servers, USB/ADB cables) or as vision-only wrappers (sending a screenshot to a multimodal LLM on every single tap).

Octodroid takes a different approach:

- **Native Rust CLI (`octodroid`)** for Linux and macOS — no Python runtime, Node server, or MCP schema bloat.
- **On-device Android app** using `AccessibilityService` — reads the real UI hierarchy and dispatches taps, text input, scrolling, and gestures directly on the phone.
- **Batched, agent-native step scripts** — run multi-step flows (`launch`, `click`, `fill`, `wait_for`, `capture`) in a single CLI call instead of one model round trip per tap.
- **Local-first transport** — communicates over a persistent keep-alive HTTP(S) connection on Wi-Fi, USB forward, or an optional public tunnel.
- **Free and open source (Apache 2.0)** — no hosted service, no per-action fee, and no API key required for the automation layer itself.

---

## How it works

```text
  AI agent / developer shell
            │
            │  octodroid do --compact --recover "launch:Settings" "click:Battery"
            ▼
  ┌─────────────────────┐
  │  Rust CLI           │  selector resolution, fuzzy matching,
  │  (laptop)           │  step batching, recovery, keep-alive daemon
  └─────────┬───────────┘
            │  persistent keep-alive HTTP(S)
            │  Wi-Fi, public tunnel, or USB forward
            ▼
  ┌─────────────────────┐
  │  Octodroid app      │  AccessibilityService kernel
  │  (Android phone)    │  UI tree, taps, text, scroll, drag,
  └─────────────────────┘  event-driven settle, structural diff
```

1. **Observe** — The Android app reads the active window's accessibility tree. The CLI fetches either a compact viewport tree (`dump`) or the full annotated tree (`ui`).
2. **Resolve** — Selectors match by text, resource ID, node ID, or spatial relationships (`edit:below:Email`). Fuzzy `smart_*` steps and `find` handle unfamiliar screens.
3. **Act** — Actions execute on-device through `AccessibilityService`. Event-driven settling waits for the UI to stop changing instead of relying on fixed `sleep` delays.
4. **Verify** — The app returns a structural diff of what changed (`+added ~changed -removed`). The CLI can wait on labels, extract values with regex, or retry with bounded recovery (`--recover`).
5. **Hand off** — When the flow hits a CAPTCHA, 2FA prompt, login, or payment screen, the phone displays a **Resume** overlay and pauses for the human before the agent continues.

**Key design choice:** Octodroid reads the **accessibility tree**, not screenshots, in its normal loop. Avoiding screenshot encoding, upload, and vision-model inference on every step is what makes it fast, deterministic, and cheap. When an app has a poor accessibility tree (games, canvas, some WebViews), it can still fall back to coordinates, screenshots (`--grid` / `--som`), or on-device OCR/CNN (`--tier2`).

---

## Competitor comparison

> Pricing and performance vary by vendor plan, device, app complexity, and network. The table below compares architectural trade-offs and cost/speed models across categories.

| Solution | Control mechanism | Setup & dependencies | Pricing model | Speed & latency profile | Best fit / main trade-off |
|---|---|---|---|---|---|
| **Octodroid** | On-device `AccessibilityService` + Rust CLI | Install APK, enable Accessibility, pair once (no ADB) | **Free & OSS ($0/action)**; only your own phone + LLM | **Fastest local loop:** keep-alive HTTP, batched `do` steps, event-driven settle, no VLM per step | Great for AI agents on real Android devices; relies on app accessibility quality (with OCR/coordinate fallbacks); Android only |
| **Appium / WebDriver** | WebDriver server bridged to device | Appium server, UIAutomator2 drivers, Node/JVM, ADB/USB | Free OSS + your own device/infra costs | **Moderate:** WebDriver HTTP round trips per command + ADB overhead | Mature QA/CI ecosystem; heavy setup and not designed for LLM agent batching |
| **Maestro** | YAML flows over ADB/IDB | CLI + JDK + ADB/USB connection | Free OSS CLI (paid cloud plans for Maestro Cloud) | **Fast for fixed flows**, but ADB-bound locally and not built for dynamic agent introspection | Great for deterministic E2E test suites; less suited for open-ended agent exploration |
| **ADB + MCP wrappers** | `adb shell` commands wrapped as MCP tools | ADB, MCP host/client config | Free OSS | **Slower per action:** spawns ADB/shell processes + MCP tool-call overhead per step | Easy to plug into MCP clients; brittle on dynamic UI and noisy on token budgets |
| **Screenshot + VLM agents** *(AppAgent, Mobile-Agent, computer-use APIs)* | Screenshot → vision model → coordinate tap | Device/emulator + multimodal API key | **Highest variable cost:** billed per image + vision tokens on every step | **Slowest:** full screenshot capture, upload, and VLM inference on every single action | Works on any visual UI including games/canvas; expensive, higher latency, and less deterministic |
| **Cloud device farms** *(BrowserStack, Sauce Labs, Firebase Test Lab)* | Remote real devices over the internet | Cloud account, SDK/Appium, upload APK | **Metered:** per device-minute or monthly seat/concurrency plans | **Network + queue latency** on every command and video/screenshot stream | Essential for multi-device OS-version QA matrices; recurring cost and remote-only control |

### Pricing, speed, and practical differences

- **Pricing:** Octodroid has **$0 automation cost**. There are no per-minute device fees, no per-step computer-use charges, and no mandatory vision tokens. Your cost scales only with your agent's text reasoning turns.
- **Speed:** Two things dominate mobile agent latency: per-action transport/process overhead (ADB/WebDriver) and per-step vision inference (screenshots + VLM). Octodroid eliminates both in the normal loop and lets an agent execute a multi-step form in **one** batched `octodroid do` call with event-driven settling.
- **Determinism:** Resource IDs, structural diffs, and spatial selectors (`edit:below:Email`) are repeatable and testable, unlike raw `(x, y)` coordinate guesses from a vision model.
- **Privacy:** In Wi-Fi mode, the UI tree never leaves your local network—no screen recordings or screenshots are uploaded to third-party servers unless you explicitly invoke `screenshot` or pass them to a remote model.
- **Limitations:** Android only (no iOS); currently pairs one phone per CLI config; canvas/game UIs require coordinate, screenshot, or `--tier2` OCR/CNN fallbacks.

---

## Documentation & License

- [Quick Start & Build Guide](docs/QUICKSTART.md) — install APK, pair CLI, run your first commands, build from source
- [CLI Reference](docs/CLI.md) — full command list, step DSL, selectors, flags, and troubleshooting
- [Agent Skill](skills/octodroid/SKILL.md) — operating instructions for AI coding agents
- **License:** Apache License 2.0 ([LICENSE](LICENSE), [NOTICE](NOTICE))
