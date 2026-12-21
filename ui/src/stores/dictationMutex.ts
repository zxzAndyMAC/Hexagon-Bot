// Global Single-Active-Mic Mutex & Shared Per-Control Runtime State (D51-DICTATION §5.3, <= 280L).
// Serialized handoff with monotonic opEpoch/activeToken ownership across all dictation surfaces.
import { useCallback, useSyncExternalStore } from 'react'

export type DictationMutexPhase = 'idle' | 'recording' | 'transcribing'

export interface DictationPolishState {
  rawText: string
  polishedText: string
  showingPolished: boolean
  insertStart: number
  insertEnd: number
}

export interface DictationControlState {
  rms: number
  rmsHistory: number[]
  elapsedMs: number
  tccNeeded: boolean
  tccRequesting: boolean
  runtimeNotice: string | null
  polish: DictationPolishState | null
}

export const EMPTY_DICTATION_CONTROL_STATE: Readonly<DictationControlState> = Object.freeze({
  rms: 0,
  rmsHistory: [],
  elapsedMs: 0,
  tccNeeded: false,
  tccRequesting: false,
  runtimeNotice: null,
  polish: null,
})

export interface DictationMutexOwner {
  commitAndRelease: () => Promise<void> | void
  abortAndRelease: () => Promise<void> | void
  startRecording?: () => Promise<void> | void
  togglePolish?: () => void
  requestTcc?: () => Promise<void> | void
  dismissNotice?: () => void
  dismissPolish?: () => void
}

export interface DictationMutexSnapshot {
  activeControlId: string | null
  phase: DictationMutexPhase
}

let snapshot: DictationMutexSnapshot = { activeControlId: null, phase: 'idle' }
let opEpoch = 0
let activeToken = 0
let inFlightTransition: Promise<void> | null = null

const owners = new Map<string, DictationMutexOwner>()
const mutexListeners = new Set<() => void>()
const controlStates = new Map<string, DictationControlState>()
const controlStateListeners = new Map<string, Set<() => void>>()

function emitMutex() { for (const fn of [...mutexListeners]) fn() }
function emitControlState(id: string) {
  const subs = controlStateListeners.get(id)
  if (subs) for (const fn of [...subs]) fn()
}

function setSnapshot(next: DictationMutexSnapshot) {
  if (snapshot.activeControlId === next.activeControlId && snapshot.phase === next.phase) return
  snapshot = next
  emitMutex()
}

export function getDictationOwner(id: string): DictationMutexOwner | undefined {
  return owners.get(id)
}

export function getDictationControlState(id: string): DictationControlState {
  return controlStates.get(id) ?? EMPTY_DICTATION_CONTROL_STATE
}

export function updateDictationControlState(
  id: string,
  patch: Partial<DictationControlState> | ((prev: DictationControlState) => DictationControlState),
): void {
  const prev = controlStates.get(id) ?? EMPTY_DICTATION_CONTROL_STATE
  const next = typeof patch === 'function' ? patch(prev) : { ...prev, ...patch }
  if (
    prev.rms === next.rms && prev.rmsHistory === next.rmsHistory &&
    prev.elapsedMs === next.elapsedMs && prev.tccNeeded === next.tccNeeded &&
    prev.tccRequesting === next.tccRequesting && prev.runtimeNotice === next.runtimeNotice &&
    prev.polish === next.polish
  ) return
  controlStates.set(id, next)
  emitControlState(id)
}

export function clearDictationControlState(id: string): void {
  if (!controlStates.has(id)) return
  controlStates.delete(id)
  emitControlState(id)
}

export function subscribeDictationControlState(id: string, listener: () => void): () => void {
  let subs = controlStateListeners.get(id)
  if (!subs) {
    subs = new Set()
    controlStateListeners.set(id, subs)
  }
  subs.add(listener)
  return () => {
    const cur = controlStateListeners.get(id)
    if (!cur) return
    cur.delete(listener)
    if (cur.size === 0) controlStateListeners.delete(id)
  }
}

export function useDictationControlState(id: string): DictationControlState {
  const subscribe = useCallback((listener: () => void) => subscribeDictationControlState(id, listener), [id])
  const getSnap = useCallback(() => getDictationControlState(id), [id])
  return useSyncExternalStore(subscribe, getSnap, getSnap)
}

export function registerDictationControl(id: string, owner: DictationMutexOwner): () => void {
  owners.set(id, owner)
  return () => {
    const existing = owners.get(id)
    if (existing === owner) {
      owners.delete(id)
    }
    if (snapshot.activeControlId === id) {
      opEpoch += 1
      activeToken = 0
      setSnapshot({ activeControlId: null, phase: 'idle' })
      void Promise.resolve(owner.abortAndRelease()).catch(() => {})
    }
  }
}

export interface DictationAcquireResult {
  granted: boolean
  token: number
  switchedFrom: string | null
}

/**
 * Serialized single-active-mic acquisition with monotonic epoch ownership.
 * Keeps `snapshot.activeControlId = prevId` during handoff so `prevOwner.commitAndRelease()`
 * can transition to `'transcribing'` without being dropped, and never grants if superseded/aborted.
 */
export async function acquireDictationControl(id: string): Promise<DictationAcquireResult> {
  const myToken = ++opEpoch
  const prevTransition = inFlightTransition ?? Promise.resolve()
  let releaseTransition!: () => void
  const currentTransition = new Promise<void>((resolve) => {
    releaseTransition = resolve
  })
  inFlightTransition = currentTransition

  try {
    await prevTransition
    if (myToken !== opEpoch || !owners.has(id)) {
      return { granted: false, token: myToken, switchedFrom: null }
    }

    let switchedFrom: string | null = null
    if (snapshot.activeControlId && snapshot.activeControlId !== id && snapshot.phase !== 'idle') {
      const prevId = snapshot.activeControlId
      const prevPhase = snapshot.phase
      const prevOwner = owners.get(prevId)
      switchedFrom = prevId
      if (prevOwner) {
        try {
          if (prevPhase === 'recording') {
            await prevOwner.commitAndRelease()
          } else {
            await prevOwner.abortAndRelease()
          }
        } catch {
          // Never block acquiring the new mic if previous control cleanup threw
        }
      }
      if (myToken === opEpoch && snapshot.activeControlId === prevId) {
        activeToken = 0
        setSnapshot({ activeControlId: null, phase: 'idle' })
      }
    }

    if (myToken !== opEpoch || !owners.has(id)) {
      return { granted: false, token: myToken, switchedFrom: null }
    }

    activeToken = myToken
    setSnapshot({ activeControlId: id, phase: 'recording' })
    return { granted: true, token: myToken, switchedFrom }
  } finally {
    if (inFlightTransition === currentTransition) inFlightTransition = null
    releaseTransition()
  }
}

export function setDictationControlPhase(id: string, phase: DictationMutexPhase, token?: number): void {
  if (snapshot.activeControlId !== id) return
  if (token !== undefined && token !== activeToken) return
  if (phase === 'idle') {
    activeToken = 0
    setSnapshot({ activeControlId: null, phase: 'idle' })
  } else {
    setSnapshot({ activeControlId: id, phase })
  }
}

export function releaseDictationControl(id: string, token?: number): void {
  if (snapshot.activeControlId !== id) return
  if (token !== undefined && token !== activeToken) return
  activeToken = 0
  setSnapshot({ activeControlId: null, phase: 'idle' })
}

export async function abortActiveDictationControl(expectedId?: string): Promise<void> {
  if (expectedId && snapshot.activeControlId !== expectedId) return
  opEpoch += 1
  if (!snapshot.activeControlId) return
  const targetId = snapshot.activeControlId
  const owner = owners.get(targetId)
  activeToken = 0
  setSnapshot({ activeControlId: null, phase: 'idle' })
  if (owner) {
    try {
      await owner.abortAndRelease()
    } catch {
      // ignore teardown errors
    }
  }
}

export function getDictationMutexSnapshot(): DictationMutexSnapshot {
  return snapshot
}

export function subscribeDictationMutex(listener: () => void): () => void {
  mutexListeners.add(listener)
  return () => {
    mutexListeners.delete(listener)
  }
}

export function useDictationMutex(): DictationMutexSnapshot {
  return useSyncExternalStore(
    subscribeDictationMutex,
    getDictationMutexSnapshot,
    getDictationMutexSnapshot,
  )
}

export function resetDictationMutexForTests(): void {
  const prevIds = [...controlStates.keys()]
  opEpoch = 0
  activeToken = 0
  inFlightTransition = null
  owners.clear()
  controlStates.clear()
  snapshot = { activeControlId: null, phase: 'idle' }
  emitMutex()
  for (const id of prevIds) emitControlState(id)
}
