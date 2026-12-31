// V413 (§5 Track 2 / INV-V412-SEC5-08..14): Single source of truth for effective session permission mode.
// Mirrors backend `resolve_effective`: `min(requestedMode, globalCeiling, ancestorModes)` + `readOnlyBot`.
import type {
  AutonomyTier,
  CanonicalSessionSnapshot,
  SessionId,
  SessionPermissionMode,
  SessionSummary,
} from '@hexagon/protocol-ts'

export const PERMISSION_MODE_ORDER: readonly SessionPermissionMode[] = [
  'read_only_plan',
  'controlled_approval',
  'workspace_auto',
  'full_autonomy',
] as const

export const AUTONOMY_TIER_RANK: Readonly<Record<AutonomyTier, number>> = {
  l0: 0,
  l1: 1,
  l2: 2,
  l3: 3,
}

export function permissionModeRank(mode: SessionPermissionMode): number {
  const idx = PERMISSION_MODE_ORDER.indexOf(mode)
  return idx >= 0 ? idx : 1
}

export interface EffectivePermissionInput {
  requestedMode: SessionPermissionMode
  globalCeiling: AutonomyTier
  sessionId?: SessionId | null
  readOnlyBot?: boolean
  sessions?: readonly SessionSummary[]
  archivedSessions?: readonly SessionSummary[]
  snapshots?: Readonly<Record<SessionId, CanonicalSessionSnapshot>>
  permissionModeBySession?: Readonly<Record<string, SessionPermissionMode>>
}

export interface EffectivePermissionResolution {
  effectiveMode: SessionPermissionMode
  requestedMode: SessionPermissionMode
  effectiveRank: number
  requestedRank: number
  ceilingRank: number
  ancestorRank: number
  effectiveCeilingRank: number
  isClampedByCeiling: boolean
}

export function resolveEffectivePermissionMode(
  input: EffectivePermissionInput,
): EffectivePermissionResolution {
  const requestedRank = permissionModeRank(input.requestedMode)
  const ceilingRank = AUTONOMY_TIER_RANK[input.globalCeiling] ?? 1
  if (input.readOnlyBot) {
    return {
      effectiveMode: 'read_only_plan',
      requestedMode: input.requestedMode,
      effectiveRank: 0,
      requestedRank,
      ceilingRank,
      ancestorRank: 0,
      effectiveCeilingRank: 0,
      isClampedByCeiling: requestedRank > 0,
    }
  }

  let ancestorRank = 3
  if (input.sessionId) {
    const findSummary = (sid: SessionId) =>
      input.snapshots?.[sid]?.summary ??
      input.sessions?.find((x) => x.session_id === sid) ??
      input.archivedSessions?.find((x) => x.session_id === sid)
    const visited = new Set<string>([input.sessionId])
    let curParent = findSummary(input.sessionId)?.parent_session_id ?? null
    while (curParent && !visited.has(curParent)) {
      visited.add(curParent)
      const parentSummary = findSummary(curParent)
      const parentMode = parentSummary?.permission_mode ?? input.permissionModeBySession?.[curParent]
      if (parentMode) {
        ancestorRank = Math.min(ancestorRank, permissionModeRank(parentMode))
      }
      curParent = parentSummary?.parent_session_id ?? null
    }
  }

  const effectiveCeilingRank = Math.min(ceilingRank, ancestorRank)
  const effectiveRank = Math.min(requestedRank, effectiveCeilingRank)
  const effectiveMode = PERMISSION_MODE_ORDER[effectiveRank] ?? 'controlled_approval'

  return {
    effectiveMode,
    requestedMode: input.requestedMode,
    effectiveRank,
    requestedRank,
    ceilingRank,
    ancestorRank,
    effectiveCeilingRank,
    isClampedByCeiling: effectiveRank < requestedRank,
  }
}
