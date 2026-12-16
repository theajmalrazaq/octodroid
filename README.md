# AgentDroid

**Zero-ADB, Zero-MCP Android Automation powered by Cloudflare-style Code Mode.**

AgentDroid splits the runtime cleanly:
- **On-Device Hands & Eyes (`mobile/`):** A lightweight Kotlin Android app running an in-process `AccessibilityService` kernel, event-driven settle, structural UI diffs, a floating `"AgentDroid is working…"` overlay, and a token-authenticated Wi-Fi server.
- **Laptop Brain (`bridge/codemode.py`):** Any frontier AI agent on your laptop (Antigravity, Claude Code, Codex, Cursor) writes compact Python snippets against the typed `phone` SDK over Wi-Fi—no USB cable, no ADB, no MCP tool-schema bloat, and no on-phone API keys.

---

## Architecture

- **On-Device Kernel (`mobile/.../kernel/`)**:
  - `AgentAccessibilityService`: In-process UI perception, `ACTION_CLICK`, `ACTION_SET_TEXT`, `dispatchGesture` tap/swipe, `scroll_to`, `capture`, `dismiss`, and smart app-name launching (`launch("Google Maps")`).
  - `EventDrivenSettler`: `AccessibilityEvent`-driven quiescence settle (replaces fixed polling loops).
  - `SelectorResolver`: `#idx`, `#res_id`, `id:`, `btn:`, `edit:`, `exact:`, and spatial selectors (`edit:below:Email`, `btn:right-of:Total`) with automatic duplicate-label disambiguation.
  - `WorkingOverlay`: Non-intrusive `TYPE_ACCESSIBILITY_OVERLAY` status pill while actions run.
- **Diff Engine (`mobile/.../tokens/`)**:
  - `ScreenDiffEngine`: Interactive-only, viewport-only structural diffs (`diff (+a ~c -r =u)`) and `truncated: N` markers.
- **Wi-Fi Bridge (`mobile/.../bridge/` & `bridge/codemode.py`)**:
  - `PhoneBridgeServer` + `BridgeForegroundService`: Token-authenticated HTTP/JSON server on `:18888` that stays alive in the background.
  - `bridge/codemode.py`: Zero-dependency Python 3 Code Mode CLI (`pair`, `run`, `sdk`).

---

## Quick Start

1. **Install the Android App**
   - Download `agentdroid-mobile.apk` from [GitHub Releases](../../releases) and install it on your Android device.
   - Enable **AgentDroid Action Kernel** in **Settings → Accessibility** *(on Android 13+, tap `⋮ → Allow restricted settings` in App Info first)*.
   - Toggle **Code Mode Wi-Fi Bridge** ON and tap **Copy Laptop Pair Command**.

2. **Pair & Run from Your Laptop**
   ```bash
   python3 bridge/codemode.py pair http://<PHONE_IP>:18888 <TOKEN>
   python3 bridge/codemode.py run -c "phone.launch('Google Maps'); return phone.dump()"
   ```

3. **View the `phone` SDK Cheatsheet**
   ```bash
   python3 bridge/codemode.py sdk
   ```

---

## Build & Test

- **Laptop Code Mode tests:**
  ```bash
  python3 -m unittest bridge/test_codemode.py -v
  ```
- **Android APK & unit tests** (JDK 17 + Android SDK 35 + Gradle 8.10+):
  ```bash
  cd mobile && gradle testDebugUnitTest assembleDebug
  ```
  CI builds and publishes `agentdroid-mobile.apk` automatically via [`.github/workflows/android.yml`](.github/workflows/android.yml).
