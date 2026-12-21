# Octodroid — Developer Guidelines

- `desktop/` is the native Linux desktop app (Rust + Rune GUI). It contains the former CLI core (deterministic action runner, bridge HTTP client, streaming LLM client, provider/config handling) ported into `desktop/src/core/`; keep it GUI-first and free of a separate daemon.
- `mobile/` is the on-device Android app (Kotlin + Jetpack Compose + Android `AccessibilityService`); keep its core automation loop ADB-free.
- The desktop app talks to the Android bridge over HTTP(S) (`/health`, `/snapshot`, `/nodes`, `/act`) and stores local config/keys at `~/.config/octodroid/config.json` (0600). Optional host-side `adb` helpers remain permitted for install/forward/setup but are not required for the agent loop.
- Keep `ScreenController` decoupled from Android framework classes so `AgentOrchestrator`, `SelectorResolver`, `ScreenDiffEngine`, `SkillCompiler`, and `SafetyGate` remain unit-testable on the JVM.
- Keep the built-in agent skills in `desktop/src/core/skills.rs` grounded in the public AndroidControl action space, deterministic `actions` batches, fast on-device OCR, and live screen reading.
- Build and test with `cd mobile && gradle testDebugUnitTest assembleDebug` and `cd desktop && cargo test` (Rune desktop needs Rust 1.99.1+).
