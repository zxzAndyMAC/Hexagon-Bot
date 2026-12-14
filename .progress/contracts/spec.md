# Domain Model & Acceptance Matrix (Z0-SPEC v1.1 · Portable Summary)

## 1. Six Core Primitives (`UuidV7` PKs) & Strict Blacklist
1. `AgentBackend` (`BackendId`) — D09 3-axis orthogonal `installation (missing|ambiguous|blocked|available) x auth (unknown|signedOut|configured|authenticated|expired|notRequired) x protocol (unknown|cli|acp|incompatible)`, projected to 4 UI badges.
2. `FallbackChain` (`FallbackChainId`) — Ordered `1..N` `FallbackSlot`s + `SlotHealth`. Auto-advance ONLY on `QuotaExhausted/RateLimited/AuthExpired/BackendUnavailable/ContextOverflow`; **Fail-Closed** on `UserCancelled/PermissionDeniedByUser/UnknownSideEffectInFlight/PolicyHardRefusal`.
3. `Bot` (`BotId`) — Hot-editable `Soul { markdown, soul_rev }` + `FallbackChain` + dual-layer `MemoryEntry`.
4. `Group` (`GroupId`) — Free multi-Bot roster + `GroupPolicy { SmartRoute | MentionOnly | LeadBot(BotId), max_bot_hops: 3 }` + no consecutive self-trigger.
5. `CanonicalSession` (`SessionId`) — Algebraic `SessionTarget = DirectBot(BotId) | GroupChat(GroupId)` + optional derived `WorkspaceScope (Unbound | GitRepo(sha256(realpath(git-common-dir))) | Directory)` + monotonic `seq` + `Turn/Attempt(attempt_epoch)` + `BackendBinding { synced_through_seq }` + `HandoffCapsule`.
6. `UsageTelemetry` (`UsageRecordId` + `QuotaSnapshot`) — `tok/s = output_tokens / active_generation_ms` (strictly excluding approval/pause/cooldown wait), `cache_hit_ratio`, `MeasurementSource (Exact|ObservedLocal|Estimated)`.

**FORBIDDEN LEGACY TERMS (0 hits in code/protocol/UI)**: `Project`, `ProjectWizard`, `Launcher`, `WorkflowPack`, `StageGate`, `RolePack`, `PendingDecisionCard`, `TeamRosterLock`, `EngineProfile`, `Thread`, `Room`.

## 2. Memory Precedence & Safety
- Order (high -> low): `Current Session Instruction > Bot Soul > WorkspaceMemory > GroupConvention > BotExperience > UserPreference`.
- `Unbound` sessions NEVER read/write `WorkspaceMemory`. Git main repo + all Worktrees share one `WorkspaceScopeId`.
- Fail-closed `SecretRedactor` blocks keys/tokens before write; `tombstoned_at` (5s UI undo) hides immediately on next turn.

## 3. Wave 1 Runnable Demo Acceptance (`W1-01..W1-10`)
- `W1-01` Zero-popup cold start directly into View 1 + <=3s engine auto-probe.
- `W1-02` Folder-less instant chat + inline/drag Git repo & Worktree binding sharing `WorkspaceMemory`.
- `W1-03` Dual-layer memory distillation, `Workspace > Global` precedence, secret redaction, 5s undo tombstone.
- `W1-04` Ordered `FallbackChain` auto-switch on quota/429 with `HandoffCapsule`, zero duplicate tools, `< current_epoch` dropped.
- `W1-05` `UnknownSideEffectInFlight` Fail-Closed pause (NEVER blind replay).
- `W1-06` Live mid-turn manual switch + switch-back `synced_through_seq` delta catch-up.
- `W1-07` 1-sentence AI-assisted Bot/Group creation (`mod+G`) -> editable Draft -> 1-click create & chat.
- `W1-08` Group 3-mode routing + `max_bot_hops=3` loop stop + single-Bot failover zero interference to sibling Bots.
- `W1-09` Real-time `tok/s` (pause-immune), TTFT, cache hit ratio, sidebar micro-card & View 3 attribution.
- `W1-10` Core proptests (`<=5s`), DAG closure, `clippy -D warnings`, `check-tokens.mjs` 142/142 WCAG AA, `check-i18n.mjs` all 7 original locales.
