# Octodroid

**Zero-ADB, Zero-MCP Android Automation with a Native Rust CLI + On-Device Accessibility Kernel.**

Octodroid splits the runtime cleanly:
- **On-Device Hands & Eyes (`mobile/`):** A lightweight Kotlin Android app running an in-process `AccessibilityService` kernel, event-driven settle & dynamic waits (`wait_for`, `wait_any`, `wait_gone`), structural UI diffs, a soft edge-glow overlay with an animated octopus badge, and a Wi-Fi server.
- **Native Rust CLI (`cli/` → `octodroid`):** A native Rust binary on your laptop (Linux/macOS) that any AI agent (Antigravity, Claude Code, Codex, Cursor) invokes directly—no Python, no USB cable, no ADB, no MCP tool-schema bloat. It transparently auto-starts a per-user keep-alive daemon (secured under `$XDG_RUNTIME_DIR/octodroid/` or `~/.cache/octodroid/`) so every call reuses one persistent HTTPS connection to the phone.

---

## Quick Start

1. **Install the Android App**
   - Download `octodroid-mobile.apk` from [GitHub Releases](../../releases) and install it on your Android device.
   - Enable **Octodroid** in **Settings → Accessibility** *(on Android 13+, tap `⋮ → Allow restricted settings` in App Info first)*.
   - Toggle **Wi-Fi Bridge** ON and tap **Copy Pair Command**.

2. **Install & Pair the Rust `octodroid` Binary**
   ```bash
   cargo install --path cli
   octodroid pair http://<PHONE_IP>:18999 <TOKEN>
   ```

3. **Drive Your Phone in 1 Batched Call**
   ```bash
   octodroid apps
   octodroid dump
   octodroid do "launch:com.google.android.apps.maps" "wait_for:#search_omnibox_text_box" "click:#search_omnibox_text_box" "fill:#search_omnibox_edit_text=Lahore"
   octodroid do --fast --compact "tap_pct:50,80" "wait_for:Result"
   octodroid daemon status        # persistent keep-alive daemon; stop with: octodroid daemon stop
   octodroid unlock
   ```
   `--fast` skips intermediate diffs/settles (final action still gets a full diff), `--compact` returns a short `{ok, captured, error, diffText}` result, and `--verbose` keeps per-action diffs.

---

## Build & Test

- **Rust CLI:**
  ```bash
  cd cli && cargo test && cargo build --release
  ```
- **Android APK & unit tests** (JDK 17 + Android SDK 35 + Gradle 8.10+):
  ```bash
  cd mobile && gradle testDebugUnitTest assembleDebug
  ```
  CI builds and publishes `octodroid-mobile.apk` automatically via [`.github/workflows/android.yml`](.github/workflows/android.yml).
