# Octodroid Quick Start

Get the Android app running, pair it with the Octodroid desktop app, add your own model key, and let the agent drive the phone.

## 1. Install the Android app

Build `mobile/app/build/outputs/apk/debug/app-debug.apk` (or download a release APK if published), install it on your Android phone, and enable **Octodroid** under **Settings → Accessibility**.

On Android 13+, open **App Info → ⋮ → Allow restricted settings** before enabling the accessibility service.

Start the bridge in the app and note the **bridge URL** (`http://127.0.0.1:8765` over `adb reverse` / USB forwarding, or the phone's Wi-Fi URL) and the **pairing token**.

## 2. Build and launch the desktop app

Requirements: Rust 1.99.1+ and a Linux desktop with X11 and/or Wayland.

```bash
cd desktop
cargo run --release
```

Headless/Qt-free UI snapshots for development:

```bash
cargo run -- --snap /tmp/octodroid-agent.png --scene agent --size 1180x800
cargo run -- --snap /tmp/octodroid-devices.png --scene devices --size 1180x800
cargo run -- --tree /tmp/octodroid-tree.txt --scene agent
```

## 3. Pair your phone

Open **Devices** in the desktop app and fill in:

- **Name** — e.g. `Pixel 9`
- **Bridge URL** — e.g. `http://127.0.0.1:8765`
- **Pairing token** — from the Android app
- **ADB serial (optional)** — only needed for multi-device USB forwarding

Press **Add device**, then **Test**. Devices are stored in `~/.octodroid_bridge.json` with permissions `0600`.

## 4. Add your LLM key

Open **Settings** and pick a provider preset (OpenAI, Groq, Google Gemini, OpenRouter, TokenRouter, DeepSeek, Mistral, xAI, Together AI, Ollama, LM Studio, or a custom endpoint). Paste your API key and press **Save changes**.

- Keys are stored locally in `~/.config/octodroid/config.json` with mode `0600`.
- Hosted providers also read standard environment variables (`OPENAI_API_KEY`, `DEEPSEEK_API_KEY`, `GROQ_API_KEY`, `OPENROUTER_API_KEY`, `TOKENROUTER_API_KEY`, `GEMINI_API_KEY`, `MISTRAL_API_KEY`, `XAI_API_KEY`, `TOGETHER_API_KEY`).
- Local/custom providers can run without a key.
- Choose a vision mode (`off`, `on`, or `only`), fast on-device OCR, explicit budgets (max steps, max actions, wall-clock seconds, observation node budget), provider cooldown, completion verification, temperature, custom instructions, and safety confirmations on the same page.
- Add named model profiles under **Model profiles**: assign a planner profile, an executor profile, and ordered fallback profiles for automatic failover on 429/503/timeouts. Optional TypeSafe Jev can be configured in its own card.
- The **Run traces** card shows the trace folder and last trace path.

## 5. Drive the phone

On **Agent**, you get a chat-style workspace: type a message such as:

> Open Settings, scroll to Battery, turn on Battery Saver, then go back home.

Press **Send** (or Enter). The chat thread shows your message, the plan, thoughts, deterministic actions, approvals, and expandable screen observations. The agent plans subgoals with `done_when` conditions, acts on fresh observations, re-observes after effectful calls, and verifies completion. The right sidebar streams the phone screen live while the agent works, alongside timing metrics (TTFT, tokens/s, steps, actions, elapsed) and the saved trace filename. Use **New chat** to start a fresh conversation.

Risky, irreversible, or ambiguous actions show a single desktop **Approve / Reject** card; Stop cancels immediately. Explicit goals authorize ordinary sends/installs, while payments, destructive deletes, and mutating ADB shell commands always confirm once.

Built-in skills on the **Skills** page shape the agent's behavior and can be toggled on or off at any time.

## 6. Run traces and benchmarks

Every run writes a JSONL trace under `~/.config/octodroid/runs/`. To evaluate the real agent loop on Redroid with metrics and a gate:

```bash
./desktop/target/release/octodroid --benchmark benchmarks/redroid-smoke.json
./desktop/target/release/octodroid --benchmark benchmarks/redroid-smoke.json --benchmark-strict
```

Add `--benchmark-device <name>` or `--benchmark-output <path>` as needed. The report includes success, wall time, steps, actions, tokens, trace paths, and optional estimated cost when `pricing` is configured in the suite.

## Repository layout

```text
mobile/     Android app: accessibility kernel, bridge server, overlay, tier-2 vision, tests
desktop/    Native Linux desktop app (Rust + Rune): GUI, deterministic agent loop, fast OCR, live screen preview, bridge client
skills/     AndroidControl-inspired skill reference used by the desktop app
docs/       Quick start guide
```

## Tests

```bash
# Desktop core (config, devices, deterministic actions, skills, providers, streaming)
cd desktop && cargo test

# Android app (JDK 17, Android SDK 35, Gradle 8.10+)
cd mobile && gradle testDebugUnitTest assembleDebug
```
