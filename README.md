# AgentDroid

**Zero-ADB, Zero-MCP Android Automation with a Native Rust CLI + On-Device Accessibility Kernel.**

AgentDroid splits the runtime cleanly:
- **On-Device Hands & Eyes (`mobile/`):** A lightweight Kotlin Android app running an in-process `AccessibilityService` kernel, event-driven settle & dynamic waits (`wait_for`, `wait_any`, `wait_gone`), structural UI diffs, a floating `"AgentDroid is working…"` overlay, and a Wi-Fi server.
- **Native Rust CLI (`cli/` → `agentdroid`):** A zero-dependency native Rust binary on your laptop that any AI agent (Antigravity, Claude Code, Codex, Cursor) invokes directly—no Python, no USB cable, no ADB, no MCP tool-schema bloat.

---

## Quick Start

1. **Install the Android App**
   - Download `agentdroid-mobile.apk` from [GitHub Releases](../../releases) and install it on your Android device.
   - Enable **AgentDroid Action Kernel** in **Settings → Accessibility** *(on Android 13+, tap `⋮ → Allow restricted settings` in App Info first)*.
   - Toggle **Code Mode Wi-Fi Bridge** ON and tap **Copy Laptop Pair Command**.

2. **Install & Pair the Rust `agentdroid` Binary**
   ```bash
   cargo install --path cli
   agentdroid pair http://<PHONE_IP>:18999 <TOKEN>
   ```

3. **Drive Your Phone in 1 Batched Call**
   ```bash
   agentdroid apps
   agentdroid dump
   agentdroid do "launch:com.google.android.apps.maps" "wait_for:#search_omnibox_text_box" "click:#search_omnibox_text_box" "fill:#search_omnibox_edit_text=Lahore"
   ```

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
  CI builds and publishes `agentdroid-mobile.apk` automatically via [`.github/workflows/android.yml`](.github/workflows/android.yml).
