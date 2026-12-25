# Octodroid

Octodroid is a native Linux desktop agent that controls a real Android phone through the Octodroid Android app. It combines a Rust + [Rune](https://github.com/anomalyco/rune) desktop GUI, your own LLM API keys, a deterministic action loop with fast on-device OCR and live screen sharing, and built-in skills inspired by public Android-control research (notably Google AndroidControl). No separate daemon, MCP server, or built-in API keys are required (headless setup/benchmark utilities are flags on the desktop binary).

## What is this project?

- **Native Linux desktop app (`octodroid`)** — one polished window with five workspaces: **Agent**, **Devices**, **Apps**, **Skills**, and **Settings**. The Agent workspace is a chat-style conversation with the Octodroid icon, streamed assistant bubbles, and a message composer. Built with Rust and Rune, styled with `rune-kit` and the OpenCode theme.
- **Built-in Virtual Android (Redroid)** — the **Devices** page can download and set up a fast native Android 15 container directly from Octodroid: it pulls the Redroid Docker image, enables GPU acceleration via `/dev/dri`, boots Android, downloads and installs the latest Octodroid APK, grants permissions, enables Accessibility, starts the bridge, forwards the port, and pairs this computer automatically. Later start/stop and re-setup are one click.
- **Bring your own model** — enter an API key for OpenAI, Groq, Google Gemini, OpenRouter, TokenRouter, DeepSeek, Mistral, xAI, Together AI, or point at a local Ollama / LM Studio / custom OpenAI-compatible endpoint. Keys are saved locally in `~/.config/octodroid/config.json` with mode `0600`, or read from provider environment variables.
- **Capability-first runtime** — planner produces subgoals with observable `done_when` conditions, the executor acts on a fresh observation, and the runtime re-observes after effectful calls. A verifier checks completion against the visible screen, a progress guard warns then stops repeated no-change loops, and structured run state (`plan`, notes, warnings) keeps memory durable. No hidden caps starve perception or force stale batching; steps, actions, wall-clock, cooldown, and node budgets are explicit settings.
- **Typed tools, no arbitrary scripts** — `actions` runs AndroidControl-style deterministic JSON actions (`click`, `long_press`, `scroll`, `scroll_to`, `open_app`, `input_text`, `navigate_home`, `navigate_back`, `wait`, `wait_for_text`, etc.) fail-fast through `/act`; indexed `#id` targets carry the observation `snapshotId` and are rejected as `stale_snapshot` if the UI changed. `look` refreshes perception, `set_plan`/`note`/`complete` manage run state, and typed host tools (`download_file`, `install_apk`, `list_packages`, `app_info`, allowlisted `android_shell`) handle host/device administration without code execution.
- **On-device Android bridge** — the Android app reads the accessibility hierarchy and dispatches taps, text input, scrolling, and gestures directly through `AccessibilityService` over `/health`, `/snapshot`, `/nodes`, and `/act`.
- **Fast screen reading + live screen share** — atomic `/snapshot` frames are decoded (JPEG/PNG) and streamed into the sidebar phone preview during a run; on-device ML Kit OCR (`tier2=1`) merges OCR text nodes into the accessibility tree for deterministic matching (`ocr:Text`, labels, resource ids).
- **Built-in skills** — toggleable playbooks injected into the system prompt: **AndroidControl deterministic actions**, **Deterministic action API**, **Safe mobile automation**, **Reliable screen reading**, and **Efficient agent loop**. Add custom instructions in Settings.
- **Live phone preview & timing** — a continuous screen-share preview in the sidebar shows what the agent is doing on the phone, with live/OCR badges, compact accessibility-tree text, and per-step latency breakdowns.
- **Vision modes & annotated screenshots** — choose `off`, `on` (text tree + screenshot with numbered Set-of-Mark badges matching node ids), or `only` (screenshot-first for sparse/custom screens). On-device ML Kit OCR and optional ONNX detector/visual boxes merge into `/nodes?tier2=1`; only the current screenshot is kept in the prompt.
- **Named model profiles & failover** — Settings lets you add named profiles, assign planner/executor roles, choose fallback profiles, and set a provider cooldown. Rate-limit/503/timeout failures put a profile on visible cooldown and automatically fail over to the next one. Optional TypeSafe Jev can choose the next typed action, with the planner/executor model as fallback.
- **Security controls** — per-device pairing tokens, constant-time auth, app allowlists (global + per-token), rate limits, audit log, and **desktop-side** Approval / Cancel confirmations for payment, send/publish, install, resume, and other risky or waiting actions (the phone shows status only).
- **Free and open source (Apache 2.0)** — works with physical phones, the built-in virtual Android container, or hosted Android instances over Wi-Fi, USB port forwarding, or an optional HTTPS tunnel.

## How it works

1. **Add a phone or virtual Android** — open **Devices**. Press **Download & setup** under **Virtual Android (Redroid)** (needs Docker) to provision and pair the container end to end, or connect a USB phone and use **Setup Octodroid**. You can also add a Wi-Fi bridge manually. Devices live in `~/.octodroid_bridge.json` (`0600`).
2. **Add a model** — open **Settings**, choose a provider, paste your API key, and save. You can also use `OPENAI_API_KEY`, `DEEPSEEK_API_KEY`, `GROQ_API_KEY`, `OPENROUTER_API_KEY`, `GEMINI_API_KEY`, `MISTRAL_API_KEY`, `XAI_API_KEY`, or `TOGETHER_API_KEY`.
3. **Describe a goal in chat** — on **Agent**, type e.g. *"Open Settings, turn on Battery Saver, then go back home"* and press **Send**.
4. **Watch it act** — the desktop app reads `/snapshot` (with merged on-device OCR and optional numbered Set-of-Mark screenshots matching node ids), shows the phone live in the sidebar, runs the model's deterministic JSON actions through `/act`, re-observes after effectful calls, and displays timing/TTFT/tokens-per-second plus the saved JSONL trace path.
5. **Hand off safely** — `ask_human(reason)` and risky permission actions pause and wait for **Resume / Cancel** or **Approve / Reject** on the desktop; the phone-side app has no Resume or Allow/Deny prompts.

## Built-in skills

Skills live in [`desktop/src/core/skills.rs`](desktop/src/core/skills.rs) and can be toggled on the **Skills** page:

- **AndroidControl deterministic actions** — maps `click`, `long_press`, `scroll`, `open_app`, `input_text`, `navigate_home`, `navigate_back`, and `wait` onto the `actions` JSON tool, grounded in Google's AndroidControl research (accessibility tree + OCR/screenshot observations).
- **Deterministic action API** — JSON action schema, fail-fast execution, snapshot-safe `#id` targets, and selector forms.
- **Safe mobile automation** — guardrails for payments, messages, installs, permissions, and ambiguous destructive actions.
- **Reliable screen reading** — how to use node ids, labels, resource ids, ML Kit OCR nodes, modals, diffs, and `look`.
- **Efficient agent loop** — plan with `done_when` conditions, act on fresh observations, record durable notes, avoid repeated no-change attempts, and verify completion.

A copy of the Android-control guidance is also available at [`skills/octodroid/SKILL.md`](skills/octodroid/SKILL.md).

## Traces and benchmarks

Every run writes an append-only JSONL trace under `~/.config/octodroid/runs/` (mode `0600`) with observations, tool calls, approvals, guard decisions, verification, and timings. The sidebar timing card shows the saved trace filename, and Settings shows the full runs folder and last trace path.

For repeatable Redroid evaluation, `octodroid --benchmark <suite.json>` runs a JSON suite through the real agent loop against the paired device and writes a report with success, wall time, steps, actions, tokens, trace paths, and optional cost estimate (when `pricing` is present in the suite):

```bash
./desktop/target/release/octodroid --benchmark benchmarks/redroid-smoke.json
./desktop/target/release/octodroid --benchmark benchmarks/redroid-smoke.json --benchmark-strict
```

Add `--benchmark-device <name>` to target a specific paired device and `--benchmark-output <path>` to choose the report path. A task can specify `expectText`, `expectPackage`, `expectPackageAbsent`, `setupActions`, `maxSteps`, and the suite can set `minSuccessRate` as a gate (non-zero exit when missed), `pricing`, and `autoApproveRisky`.

## Security and safety

Every bridge request requires a per-device pairing token (`Authorization: Bearer ...`). Pairing files and desktop config/keys are created with owner-only permissions (`0600`). Requests and action batches are rate-limited, and auth failures are logged by the Android bridge.

Risky actions are never silently executed. The centralized desktop `SafetyGate` classifies phone actions and host tools before dispatch, using the explicit user goal to authorize ordinary reversible actions (for example sending a message the user explicitly asked for, or installing an app the user named). Financial payments, destructive deletes, and mutating ADB shell commands always require one confirmation, even when the goal mentions them; ambiguous sends/installs or actions in payment/messaging apps also confirm. A single in-chat **Approve / Reject** (or **Resume / Cancel**) card is shown desktop-only, approval is remembered per action fingerprint for the run so it is never asked twice, and approved phone actions skip the phone-side gate. The phone-side `SafetyGate` remains defense-in-depth for direct bridge calls. Confirmation times out and cancels on the phone after ~120 seconds; Stop cancels immediately. Ordinary navigation, search, typing, and safe gestures are not gated.

## Vision fallback and games

For sparse/empty accessibility trees, `/nodes?tier2=1` merges real tree nodes with ML Kit OCR blocks and optional detector boxes. OCR nodes use `source: "ocr"`, confidence `0.85`; detector/template nodes use `source: "detector"` with confidence. Synthetic nodes overlapping a real tree node above IoU 0.5 are dropped, and unchanged frames reuse cached results. OCR and detection run concurrently.

The ONNX `icon_detect` model is Microsoft OmniParser's `icon_detect` (**AGPL-3.0**) and is **not bundled**. `mobile/scripts/fetch-icon-detect.sh` downloads it only if you opt in. Without it, tier-2 still runs on-device OCR and reports CNN status as `not_installed`. See [NOTICE](NOTICE).

## Build and run

Requirements: Rust 1.99.1+ (for the pinned Rune revision), Linux desktop with X11 and/or Wayland, JDK 17 + Android SDK 35 + Gradle 8.10+ for the Android app.

```bash
# Desktop app (Linux)
cd desktop
cargo build --release
./target/release/octodroid

# Android app
cd mobile
gradle testDebugUnitTest assembleDebug
```

Virtual Android prerequisites: Docker for the native Redroid Android container, plus ADB, Linux `loop`, and kernel binderfs support. If Docker, ADB, the Docker daemon, or required kernel support is missing, **Download & setup** prompts once for administrator authorization (via polkit/`pkexec`), installs the missing packages with the system package manager, starts the Docker service, loads the kernel modules, then continues the Redroid setup. If it adds your account to the `docker` group, log out and back in once before retrying. First-time setup downloads the Redroid image (~730 MB) and Octodroid APK; later starts reuse the same container data.

Optional environment overrides:

- `OCTODROID_DESKTOP_CONFIG` / `OCTODROID_DESKTOP_CONFIG_DIR` — desktop config file / directory.
- `OCTODROID_CONFIG` — device pairing file (defaults to `~/.octodroid_bridge.json`).
- `OCTODROID_URL` + `OCTODROID_TOKEN` (+ `OCTODROID_ADB_SERIAL`) — use an ad-hoc bridge endpoint without saving a device.
- `RUST_LOG` — verbose bridge/LLM logging for troubleshooting.

See [Quick Start & Build Guide](docs/QUICKSTART.md).

## Acknowledgements

- [google/artemis](https://github.com/google/artemis) (Apache-2.0) — ideas and techniques adapted into Octodroid's Android bridge: API 33+ batched node prefetch (`FLAG_PREFETCH_DESCENDANTS_HYBRID`), visibility and viewport-bounds clipping, recursion depth cap, `TYPE_WINDOW_STATE_CHANGED` package caching to reduce Binder stalls, atomic `/snapshot` (tree + screenshot in one round trip), and structured action error codes.
- [Google AndroidControl](https://github.com/google-research/google-research/tree/master/android_control) — public research on accessibility-tree + screenshot observations and the `click` / `long_press` / `scroll` / `open_app` / `input_text` / `navigate_home` / `navigate_back` / `wait` action space used as the basis for the built-in skill.
- [AppAgent](https://github.com/mnotgod96/AppAgent), [Mobile-Agent](https://github.com/X-PLUG/MobileAgent), and [DroidRun / MobileRun](https://github.com/droidrun/mobilerun) — UI state representation and ranked element diagnostics approaches. See [NOTICE](NOTICE).

## Documentation & License

- [Quick Start & Build Guide](docs/QUICKSTART.md)
- [AndroidControl skill reference](skills/octodroid/SKILL.md)
- **License:** Apache License 2.0 ([LICENSE](LICENSE), [NOTICE](NOTICE))
