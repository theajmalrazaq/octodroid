# Octodroid Quick Start

Get the Android app running, pair the Rust CLI, and run live LLM-driven phone tasks. For all commands and flags, see [CLI Reference](CLI.md).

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

Pairing tokens are per-device and managed from the CLI: `octodroid tokens list`, `octodroid tokens create <label> --app <pkg>`, `octodroid tokens rotate`, `octodroid tokens revoke <id>`; `octodroid scope set <pkg>...` restricts which apps the bridge may act in; `octodroid audit` inspects the on-device audit log. Payment, send/publish, and install actions show a **Deny / Allow** prompt on the phone before running.

## 3. Drive the phone

```bash
octodroid apps
octodroid dump
octodroid ui --json
```

Run live LLM agent tasks (always SSE streaming; no replay/skills):

```bash
export OCTODROID_LLM_KEY=...
export OCTODROID_LLM_URL=https://api.openai.com/v1
export OCTODROID_LLM_MODEL=gpt-4o-mini
octodroid task --timing --batch "Open Settings, search for About phone, and report the Android version"
octodroid tasks trajectory <task-id>
```

The model reads the phone screen, streams OctoScript, executes safe statements early, runs buffered device actions, and receives compact UI diffs back after each block.

For canvas/game screens use `octodroid ui --tier2` or `octodroid canvas`; for sparse screens the app merges OCR/detector nodes tagged with source and confidence.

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
mobile/     Android app: accessibility kernel, bridge server, overlay, tier-2 vision, tests
cli/        Native Rust CLI: live streaming LLM agent loop, bridge HTTP client, UI/task commands
skills/     Agent skill for using Octodroid
docs/       Quick start and CLI reference
```
