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
- `ground` calls any OpenAI-compatible multimodal endpoint (vLLM, Ollama, llama.cpp, LM Studio) with screenshot + UI tree. Backends adapt open-source grounding formats:
  - `som` (default): set-of-mark numbered overlay + node list; expects `{"node_id": N}`; default coords `norm1000`.
  - `ui-tars`: UI-TARS `<point>` prompt/action parsing; default coords `resized` (smart-resized 28px grid).
  - `uground`: UGround grounding prompt; default coords `norm1000`.
  - Override with `--coord-space auto|norm1000|pixel|resized`, debug overlay with `--som-out /tmp/som.jpg`, and tap the result with `--click`.
  - Default endpoint `http://127.0.0.1:11434/v1/chat/completions`; env vars `OCTODROID_GROUND_ENDPOINT`, `OCTODROID_GROUND_MODEL`, `OCTODROID_GROUND_API_KEY`, `OCTODROID_GROUND_BACKEND`, `OCTODROID_GROUND_COORD_SPACE`, `OCTODROID_VLM_TIMEOUT_SECS`.

```bash
# Local examples (start the model server separately)
ollama pull qwen2.5vl:3b
octodroid ground --backend som --model qwen2.5vl:3b --click "Open Wi-Fi settings"

vllm serve ByteDance-Seed/UI-TARS-2B-SFT --served-model-name ui-tars-2b --port 8000
octodroid ground --backend ui-tars --endpoint http://127.0.0.1:8000/v1/chat/completions \
  --model ui-tars-2b "tap Airplane mode"

vllm serve osunlp/UGround-V1-2B --served-model-name uground-v1-2b --port 8001
octodroid ground --backend uground --endpoint http://127.0.0.1:8001/v1/chat/completions \
  --model uground-v1-2b "tap search"
```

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
