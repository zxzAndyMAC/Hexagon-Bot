// V413 (§6 Track 1 / INV-V412-SEC6-01..08): External per-PTY size policy store (`store.ts +0L`).
// Survives PtyDrawer collapse unmount and AppShell full-width sidecar unmount; prunes removed PTYs.
import { useSyncExternalStore } from 'react'
import type { PtyDimensions, PtySessionId } from '@hexagon/protocol-ts'

export type PtySizePolicy =
  | { readonly mode: 'auto' }
  | { readonly mode: 'manual'; readonly dimensions: Readonly<PtyDimensions> }

const AUTO_POLICY: PtySizePolicy = Object.freeze({ mode: 'auto' })
const policyBySession = new Map<PtySessionId, PtySizePolicy>()
const listeners = new Set<() => void>()

function emitChange(): void {
  for (const listener of listeners) listener()
}

export function getPtySizePolicy(ptySessionId: PtySessionId | null | undefined): PtySizePolicy {
  if (!ptySessionId) return AUTO_POLICY
  return policyBySession.get(ptySessionId) ?? AUTO_POLICY
}

export function setPtySizePolicy(ptySessionId: PtySessionId, policy: PtySizePolicy): PtySizePolicy {
  const prev = policyBySession.get(ptySessionId) ?? AUTO_POLICY
  if (policy.mode === 'auto') {
    if (!policyBySession.has(ptySessionId)) return prev
    policyBySession.delete(ptySessionId)
    emitChange()
    return prev
  }
  const next: PtySizePolicy = {
    mode: 'manual',
    dimensions: { cols: policy.dimensions.cols, rows: policy.dimensions.rows },
  }
  if (
    prev.mode === 'manual' &&
    prev.dimensions.cols === next.dimensions.cols &&
    prev.dimensions.rows === next.dimensions.rows
  ) {
    return prev
  }
  policyBySession.set(ptySessionId, next)
  emitChange()
  return prev
}

export function setPtyManualDimensions(
  ptySessionId: PtySessionId,
  dimensions: PtyDimensions,
): PtySizePolicy {
  return setPtySizePolicy(ptySessionId, { mode: 'manual', dimensions })
}

export function setPtyAutoMode(ptySessionId: PtySessionId): PtySizePolicy {
  return setPtySizePolicy(ptySessionId, AUTO_POLICY)
}

export function prunePtySizePolicies(activeIds: Iterable<PtySessionId>): void {
  if (policyBySession.size === 0) return
  const keep = new Set<PtySessionId>(activeIds)
  let changed = false
  for (const id of policyBySession.keys()) {
    if (!keep.has(id)) {
      policyBySession.delete(id)
      changed = true
    }
  }
  if (changed) emitChange()
}

export function resetAllPtySizePolicies(): void {
  if (policyBySession.size === 0) return
  policyBySession.clear()
  emitChange()
}

export function subscribePtySizePolicies(listener: () => void): () => void {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

export function usePtySizePolicy(ptySessionId: PtySessionId | null | undefined): PtySizePolicy {
  return useSyncExternalStore(
    subscribePtySizePolicies,
    () => getPtySizePolicy(ptySessionId),
    () => AUTO_POLICY,
  )
}
