# Octodroid: Adaptive Local Batch Execution

* **Author:** Octodroid Engineering
* **Date:** 2026-12-21

## Overview

Octodroid already executes batched actions, resolves selectors, checks `expect` postconditions, guards steps with `ifVisible`, waits for UI events, and scrolls inside Android's accessibility service. The gap is not a missing second workflow engine. The gap is that a single `/act` batch cannot recover safely from minor UI differences on unfamiliar screens without going back to the LLM.

This concept extends the existing Android `/act` endpoint (`PhoneBridgeServer.kt`, `AgentAccessibilityService.kt`), `SelectorResolver.kt`, and Rust bridge client (`desktop/src/core/backend.rs`, `desktop/src/core/actions.rs`) with flat, optional per-step policies, safer selector resolution, stronger postconditions, and structured outcomes. Rust remains the high-level planner and replans only when local recovery cannot safely proceed.

## Analysis

Multi-lens review (design/safety, codebase details, scope/simplicity, comprehension/token cost, implementation readiness, and structure) confirms the concept fits inside `/act` and `SelectorResolver` without introducing a separate `WorkflowExecutor`, **provided four existing blockers are fixed and general-purpose branching trees are cut**.

### 1. Four Existing Blockers Found in the Codebase

1. **`SafetyGate` checks declared selector strings, not the resolved `UiNode` (`SafetyGate.kt:92-172`).**
   If a step declares `altSelectors` or falls back to scroll recovery and resolves to a `Send`, `Buy`, or `Delete` button, evaluating `SafetyGate` only on `act.selector` allows an unsafe action to run without confirmation. `SafetyGate` also currently covers `payment`, `send`, and `install`, but not `delete` phrases.
   * **Fix:** Re-run `SafetyGate.evaluate(...)` on the resolved `UiNode`'s actual `label`, `desc`, and `resId` right before dispatch, and add `delete` phrases.
2. **Rust strips outcome metadata (`desktop/src/core/backend.rs:59-71, 373-403`).**
   `compact_outcome()` drops `code`, `matchedNodeId`, `settledBy`, `autoDismissed`, and `timings`, and `act_failed_index()` treats any `ok != true` as a hard failure. Rust cannot distinguish `recovered`, `skipped`, `uncertain`, or `requires_confirmation` from a hard failure without fixing this contract.
   * **Fix:** Preserve structured fields in `compact_outcome()` using one canonical `camelCase` JSON contract (`#[serde(rename_all = "camelCase", default)]` in Rust, `@Serializable` defaults in Kotlin).
3. **Android wait/launch loops ignore a single monotonic deadline (`AgentAccessibilityService.kt:739, 832, 915, 941, 969`).**
   `EventDrivenSettler.kt` now uses `System.nanoTime() / 1_000_000L` and a single absolute deadline, but wait/launch loops inside `AgentAccessibilityService.kt` still use `System.currentTimeMillis()` with hardcoded `5s`/`6s`/`15s` minimums.
   * **Fix:** Unify all wait/poll/settle/retry loops onto an injectable monotonic `clockMs: () -> Long` and bound every call by `remainingMs = (batchDeadlineMs - clockMs()).coerceAtLeast(0L)`. Pause deadline consumption during `awaitDesktopApproval()`.
4. **Rust splits batches on `CompiledOp::Wait` (`desktop/src/core/actions.rs:395-407`).**
   Any wait inside a batch splits execution into separate `/act` HTTP calls, breaking single-deadline and local-continuation behavior.
   * **Fix:** Forward `wait` inside the single `/act` request when adaptive policy or a shared deadline is present.

### 2. Core Design Trade-Offs and Counter-Arguments

* **Ambiguity vs. recovery (`SelectorResolver.kt:98-109`):** `matchText()` returns the first match across exact, interactive substring, and non-interactive substring checks. On unfamiliar screens, automatic fallback recovery can click the wrong element and report `recovered`.
  * **Mitigation:** Add `resolveDetailed(selector, nodes): ResolutionResult` returning match kind, score, and ambiguous count (keeping `resolve()` as a thin wrapper). Recovery fails closed and returns to Rust whenever two or more interactive nodes tie at equal match quality.
* **False-positive postconditions (`AgentAccessibilityService.kt:1035-1041`):** Checking whether typed text appears anywhere on screen matches an unsent composer box, not a sent message.
  * **Mitigation:** Support `expect`, `expectGone`, and `expectNotIn` (verify text is no longer inside a specific input node, while optionally confirming it appears on screen). Force post-action snapshots whenever any of these assertions are set, even when `skipDiff = true`. Return `uncertain` instead of `success` when evidence is incomplete, and never auto-retry on `uncertain`.
* **Silent auto-dismissal side effects:** `scroll_to`, `wait_for`, `wait_any`, and `wait_gone` currently call `autoDismissInterruption()` silently up to 2 times (`AgentAccessibilityService.kt:646-655, 922-930`). That mutates UI state before a step guard runs and can hide a dialog Rust needed to inspect.
  * **Mitigation:** Record every dismissed dialog explicitly in the step trace (`autoDismissed`), and skip auto-dismiss on unknown high-impact dialogs.
* **Retry budget and rate limiting (`PhoneBridgeServer.kt:890`):** `security.actionLimiter` currently counts declared steps, not internal retries or scrolls. A 4-step batch with recovery could trigger dozens of physical gestures.
  * **Mitigation:** Enforce an internal per-request dispatch budget cap and restrict `maxRetries` (0–2) unconditionally on Android to an allowlist of safe, idempotent operations (`wait_for`, `wait_any`, `wait_gone`, `capture`, `scroll_to`, UI reads). Never auto-retry `click`, `tap`, `long_click`, `drag`, `press_enter`, or submit-capable `fill`.
* **Old-server compatibility trap (`PhoneBridgeServer.kt:220`):** Because `ignoreUnknownKeys = true` is set, a newer desktop client sending `expectGone` or `onFailure: "abort"` to an older Android APK would have those fields silently ignored.
  * **Mitigation:** Advertise `"adaptiveBatch": 1` in `/health`; Rust sends adaptive fields only when the connected phone advertises support.
* **Token cost of larger schemas (`desktop/src/core/skills.rs:17-116`):** Adding many required fields inflates every system prompt and slows LLM output on simple clicks.
  * **Mitigation:** Keep the default action shape minimal and document optional flat fields concisely. Omit trace fields (`usedSelector`, `attempts`, `settledBy`, `autoDismissed`, `postcondition`) when they hold default values on plain `success` outcomes.

### 3. Structural Fit

`AgentAccessibilityService.kt` is already over 1,700 lines. Rather than inflating `execute()` further or creating a new `WorkflowExecutor`:

* Add `resolveDetailed()` directly in `SelectorResolver.kt`.
* Add a small pure-JVM helper (`BatchStepPolicy.kt` in `kernel/`) for idempotency checks, assertion evaluation (`expect` / `expectGone` / `expectNotIn`), and status mapping (`success`, `recovered`, `skipped`, `uncertain`, `failed`, `requires_confirmation`).
* Call that helper directly from `PhoneBridgeServer.kt`'s existing `/act` loop and `AgentAccessibilityService.execute()`.
* Keep pure-JVM testability per `AGENTS.md` using injected `clockMs: () -> Long`.

### 4. What to Cut from Scope

On unfamiliar screens, the model has not seen step 2 or 3 yet. General branching trees encourage speculative planning that wastes output tokens and still triggers replans.

* **Keep:** `altSelectors`, opt-in bounded `scrollFallback` (default `false`), flat `ifVisible` / `ifAbsent` step guards, `onFailure: "abort" | "skip"`, `expect` / `expectGone` / `expectNotIn`, idempotent-only `maxRetries` (0–2), single absolute monotonic `deadlineMs`, structured status enum, and compact trace.
* **Cut:** Nested `if/else` trees, jumps/goto expressions, mini-scripting DSLs inside `/act`, generic `continue` after arbitrary failure, and automatic retry of mutating actions.

## Goals vs. Non-Goals

* **In-Scope Goals:**
  * Extend existing `/act` and `SelectorResolver` with flat, optional adaptive fields.
  * Re-check `SafetyGate` against resolved `UiNode` metadata and add `delete` phrases.
  * Reject ambiguous selector recovery (fail closed to Rust).
  * Enforce one absolute monotonic `deadlineMs` across waits, retries, scrolls, and postcondition checks inside `/act` (paused during HITL approval).
  * Distinguish `success`, `recovered`, `skipped`, `uncertain`, `failed`, and `requires_confirmation` across Kotlin and Rust.
  * Support `expectGone` and `expectNotIn` so composer text is not mistaken for completed intent.
  * Advertise `"adaptiveBatch": 1` in `/health` and preserve full backward compatibility with legacy callers and single-step tools.
* **Out-of-Scope Non-Goals:**
  * Separate `WorkflowExecutor`, second action system, or worker-agent architecture.
  * Nested branching DSLs or expressions inside `/act`.
  * Persistent workflow recording and replay.
  * Multi-device orchestration or concurrent conflicting actions on one phone.
  * External benchmarking against Maestro or Mobilerun in this iteration.
  * Automatic retries of non-idempotent or high-impact actions (`click`, `tap`, `drag`, `press_enter`, `send`, `purchase`, `delete`, `payment`).

## Key Decisions & Staging for Next Steps

Open decisions to confirm before moving to `/egm-draft`:

1. **Legacy `ok` mapping for `uncertain`:** Map `uncertain` to `ok = false` (recommended default so Rust inspects/replans instead of treating an unverified action as done).
2. **Default for `scrollFallback`:** Keep `scrollFallback = false` (opt-in per step) to avoid unexpected scrolling on unfamiliar screens.
3. **Unconditional idempotency enforcement:** Reject `maxRetries` on `click`, `tap`, `drag`, `press_enter`, and submit-capable `fill` on Android even if requested by the model.
4. **Auto-dismiss visibility:** Surface `autoDismissed` entries in the compact trace and pause auto-dismiss on unknown high-impact dialogs.
