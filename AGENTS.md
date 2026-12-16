# AgentDroid Mobile — Developer Guidelines

- This repository is **100% mobile-only** (Kotlin + Jetpack Compose + Android AccessibilityService in `mobile/`).
- Do **not** add ADB, host-side Python bridges, or localhost polling servers.
- Keep `ScreenController` decoupled from Android framework classes so `AgentOrchestrator`, `SelectorResolver`, `ScreenDiffEngine`, `SkillCompiler`, and `SafetyGate` remain unit-testable on the JVM.
- Build and test with `cd mobile && gradle testDebugUnitTest assembleDebug`.
