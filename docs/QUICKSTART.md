# Octodroid Quick Start

Get the Android app running, pair the Rust CLI, and give any AI agent (Claude Code, Codex, Antigravity, Cursor) one fast command to drive the phone. Zero LLM API keys, zero MCP tool bloat, zero hardcoded app recipes. For all commands and flags, see [CLI Reference](CLI.md).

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
octodroid do 'launch("Settings"); scroll_to("Display", "down"); click("Display");'
octodroid dump
octodroid ui --json
```

Each `octodroid do` call executes 1–5 complete OctoScript steps on the phone, resolves labels like `"Display"` or `"Search"` at runtime, and returns `{ok, error, failedStatement, logs, actions, screen}` in **one** response (compact screen after `launch`/`open_url` or failure, compact diff otherwise).

For canvas/game screens use `octodroid ui --tier2` or `octodroid canvas`; for sparse screens the app merges OCR/detector nodes tagged with source and confidence.

## 4. Use with an AI agent

Copy the skill into your agent's skills directory:

```bash
mkdir -p ~/.agents/skills/octodroid
cp skills/octodroid/SKILL.md ~/.agents/skills/octodroid/SKILL.md
```

Use `~/.agents/skills` for OpenCode/Antigravity, `~/.claude/skills` for Claude Code, or `~/.codex/skills` for Codex.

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
cli/        Native Rust CLI: `octodroid do` runner, OctoScript interpreter, bridge HTTP client, UI commands
skills/     Minimal generic agent skill (`skills/octodroid/SKILL.md`)
docs/       Quick start and CLI reference
```
