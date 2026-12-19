# Octodroid Quick Start

Get the Android app running, pair the Rust CLI, and optionally install the AI agent skill. For all commands, flags, and selectors, see [CLI Reference](CLI.md).

## 1. Install the Android app

Download `octodroid-mobile.apk` from [GitHub Releases](https://github.com/theajmalrazaq/octodroid/releases), install it on your Android phone, and enable **Octodroid** under **Settings → Accessibility**.

On Android 13+, open **App Info → ⋮ → Allow restricted settings** before enabling the accessibility service.

## 2. Build & pair the CLI

```bash
cargo install --path cli
octodroid pair http://<PHONE_IP>:18999 <TOKEN>   # or paste the pair command shown in the app
octodroid status
```

The app displays the pair command after you tap **Start**. Pairing is saved to `~/.octodroid_bridge.json` (permissions `0600` on Unix), and the CLI auto-starts a local keep-alive daemon on first use.

Pairing tokens are per-device and managed from the CLI: use `octodroid tokens list`, `octodroid tokens create <label> --app <pkg>`, `octodroid tokens rotate`, and `octodroid tokens revoke <id>`; use `octodroid scope set <pkg>...` to restrict which apps the bridge may act in, and `octodroid audit` to inspect the on-device audit log. Payment, send/publish, and install actions show a **Deny / Allow** prompt on the phone before running. See [Security and safety](CLI.md#security-and-safety).

## 3. Drive the phone

```bash
octodroid apps
octodroid dump
octodroid do --compact \
  "launch:Settings" \
  "wait_for:Search settings" \
  "click:#search_action_bar_title" \
  "fill:#search_action_bar_title=wifi" \
  "press_enter" \
  "wait_for:Wi-Fi"
```

For unfamiliar screens or open-ended goals, let the LLM loop drive:

```bash
octodroid task "Open Settings, search for About phone, and report the Android version"
octodroid tasks trajectory <task-id>
```

Use `octodroid ui` / `octodroid ui --json` for inspection; agents call the `octodroid` CLI directly (`task`, `tasks`, `ui`, `act` via `do`).

## 4. Use with an AI agent

Copy the skill into your agent's skills directory:

```bash
mkdir -p ~/.agents/skills/octodroid
cp skills/octodroid/SKILL.md ~/.agents/skills/octodroid/SKILL.md
```

Use `~/.agents/skills` for OpenCode, `~/.claude/skills` for Claude Code, or `~/.codex/skills` for Codex.

## Build & test from source

```bash
# Rust CLI
cd cli && cargo test && cargo build --release

# Android app (JDK 17, Android SDK 35, Gradle 8.10+)
cd mobile && gradle testDebugUnitTest assembleDebug
```

## Repository layout

```text
mobile/     Android app: accessibility kernel, bridge server, overlay, tests
cli/        Native Rust CLI: commands, selector resolver, LLM agent loop, benchmark
skills/     Agent skill for using Octodroid well
docs/       Quick start and CLI reference
```
