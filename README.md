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

## Unseen Screens: Structured UI, Fuzzy Intents & Visual Grounding

The fast scripted flow above is unchanged. For screens you have not scripted (new apps, WebViews, canvas UI), use these additions:

```bash
# Structured tree (ids, bounds, normalized 0-1000 coords) and fuzzy candidate ranking
octodroid ui --json
octodroid find --role btn "optimize storage"
octodroid find --role edit "search settings"

# Intent steps inside do: resolve fuzzy text, auto-scroll, fill edit-first
octodroid do "launch:Settings" "smart_click:optimize storage" "smart_wait:Storage"
octodroid do "launch:Settings" "smart_click:Storage" "smart_fill:search settings=wifi"

# Bounded recovery: on a failed click/fill/wait_for, re-observe, dismiss system
# dialogs, scroll, fuzzy-resolve the selector, and retry once
octodroid do --recover "launch:Settings" "click:Storage" "click:Optimize now"
```

- `smart_click:` / `smart_fill:` / `smart_wait:` accept optional `btn:`, `edit:`, `exact:`, and imperative verbs (`click ...`). Failures include top candidates and scores in diagnostics.
- Tuning env vars: `OCTODROID_SMART_SCROLLS` (default 2), `OCTODROID_RECOVER_SCROLLS` (default 4), `OCTODROID_SMART_WAIT_MS` (default 5000).
- `ui`, `find`, `smart_*`, and recovery use the structured `GET /nodes` endpoint added to the mobile bridge; older APKs automatically fall back to parsing `/dump`. Rebuild/install the APK to get exact bounds for every node.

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
