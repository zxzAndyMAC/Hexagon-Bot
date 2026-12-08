import { useCallback, useEffect, useSyncExternalStore } from 'react'
import { api } from './api'
import type { TaskProgressSnapshot } from './gen/TaskProgressSnapshot'
import type { TimelineTurnWindow } from './gen/TimelineTurnWindow'
import { useUiStore } from './store'
import { memberTurn, type Row } from './timelineModel'

type View = { last?: TaskProgressSnapshot; unverified: boolean; loading: boolean; choice?: boolean }
type Slot = { view: View; serial: number; mark: number; listeners: Set<() => void> }
const slots = new Map<string, Slot>()
const initial: View = { unverified: false, loading: false }
const keyOf = (scope: PlanScope) => JSON.stringify([scope.epoch, scope.project, scope.agent, scope.root])
export type PlanScope = { project: string; epoch: number; agent: string; root: number }
function slot(key: string) {
  let s = slots.get(key)
  if (!s) {
    s = { view: initial, serial: 0, mark: -1, listeners: new Set() }
    slots.set(key, s)
  }
  return s
}
function publish(s: Slot, patch: Partial<View>) {
  s.view = { ...s.view, ...patch }
  s.listeners.forEach((fn) => fn())
}
// R10: virtualization is not the lifetime of a user's collapse preference.
useUiStore.subscribe((next, prev) => {
  if (next.projectEpoch !== prev.projectEpoch || next.projectRoot !== prev.projectRoot) slots.clear()
})
export async function readProgress(scope: PlanScope, mark: number, force = false) {
  const key = keyOf(scope),
    s = slot(key)
  if (!force && s.mark >= mark) return
  const seq = ++s.serial
  s.mark = Math.max(s.mark, mark)
  publish(s, { loading: true })
  const current = () =>
    s.serial === seq &&
    slots.get(key) === s &&
    useUiStore.getState().projectEpoch === scope.epoch &&
    useUiStore.getState().projectRoot === scope.project
  try {
    const data = await api.taskProgress({
      expected_project_root: scope.project,
      agent_id: scope.agent,
      activation_root_turn_id: scope.root,
    })
    if (!current()) return
    if (
      data.project_root !== scope.project ||
      data.agent_id !== scope.agent ||
      data.activation_root_turn_id !== scope.root ||
      data.availability !== 'ready' ||
      !data.counts
    ) {
      publish(s, { loading: false, unverified: true })
      return
    }
    if ((data.confirmed_event_id ?? -1) < (s.view.last?.confirmed_event_id ?? -1)) {
      publish(s, { loading: false })
      return
    }
    publish(s, { last: data, loading: false, unverified: false })
  } catch {
    if (current()) publish(s, { loading: false, unverified: true })
  }
}
export function useTaskProgress(scope: PlanScope, mark: number, initialOpen?: boolean) {
  const key = keyOf(scope)
  const subscribe = useCallback(
    (fn: () => void) => {
      const s = slot(key)
      s.listeners.add(fn)
      return () => {
        s.listeners.delete(fn)
      }
    },
    [key],
  )
  const view = useSyncExternalStore(subscribe, () => slot(key).view)
  const { project, epoch, agent, root } = scope
  useEffect(() => {
    void readProgress({ project, epoch, agent, root }, mark)
  }, [project, epoch, agent, root, mark])
  useEffect(() => {
    const s = slot(key)
    if (
      initialOpen !== undefined &&
      s.view.choice === undefined &&
      (s.view.unverified || s.view.last?.entries.some((e) => e.kind === 'manual'))
    ) {
      publish(s, { choice: initialOpen })
    }
  }, [key, initialOpen, view.last, view.unverified])
  return {
    view,
    choose: (choice: boolean) => publish(slot(key), { choice }),
    retry: () => void readProgress(scope, mark, true),
  }
}

// The visible row only anchors the plan. Its contents always come from the complete host projection.
export function planAnchors(
  turns: TimelineTurnWindow[],
  rows: { id: number; agent: string | null; turn?: number }[],
) {
  const anchors = new Map<number, { root: number; agent: string; active: boolean; turn?: number }>()
  const seen = new Set<number>()
  // A resumed segment owns the current display when it is visible. On older
  // pages keep the same activation anchored to its visible historical segment.
  const ordered = [...turns.filter((t) => t.end_id == null), ...turns.filter((t) => t.end_id != null)]
  for (const t of ordered) {
    const root = t.task_root_id,
      agent = t.agent_id
    if (!root || !agent || seen.has(root)) continue
    const row = rows.find(
      (r) =>
        r.agent === agent &&
        r.id >= t.start_id &&
        (t.end_id == null || r.id <= t.end_id) &&
        (r.turn !== undefined
          ? r.turn === t.start_id
          : !turns.some(
              (inner) =>
                inner.agent_id === agent &&
                inner.start_id > t.start_id &&
                r.id >= inner.start_id &&
                (inner.end_id == null || r.id <= inner.end_id),
            )),
    )
    if (!row) continue
    seen.add(root)
    const turn = turns.find(
      (s) => s.task_root_id === root && s.agent_id === agent && s.end_id == null,
    )?.start_id
    anchors.set(row.id, {
      root,
      agent,
      active: t.start_id === turn,
      turn: t.start_id === turn ? turn : undefined,
    })
  }
  return anchors
}

// A result-only page can display the matching call from boundary_pairs. Its
// row key and turn belong to that call even when it is outside page.items.
export function timelinePlanAnchors(turns: TimelineTurnWindow[], rows: Row[]) {
  return planAnchors(turns, rows.map(row => {
    if (row.type === 'item' || row.type === 'toolgroup' || row.type === 'sysgroup') {
      const item = row.type === 'item' ? row.item : row.items[0]
      return { id: row.idx, agent: item.event.agent_id, turn: memberTurn(item) }
    }
    const turn = row.type === 'chapter' ? row.idx : turns.find(span => span.end_id === row.idx)?.start_id
    return { id: row.idx, agent: row.agentId, turn }
  }))
}
