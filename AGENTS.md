# Octodroid — Developer Guidelines

- `mobile/` is the on-device Android app (Kotlin + Jetpack Compose + Android `AccessibilityService`); keep its core automation loop ADB-free.
- `cli/` is the native Rust CLI (`octodroid`); optional host-side `adb` helpers (app install, permission grants, logcat, setup, multi-device forwarding) are allowed in `cli/` while keeping the normal observation/action loop over HTTP(S) + `AccessibilityService`.
- Keep `ScreenController` decoupled from Android framework classes so `AgentOrchestrator`, `SelectorResolver`, `ScreenDiffEngine`, `SkillCompiler`, and `SafetyGate` remain unit-testable on the JVM.
- Build and test with `cd mobile && gradle testDebugUnitTest assembleDebug` and `cd cli && cargo test`.
