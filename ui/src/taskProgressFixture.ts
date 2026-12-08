import type { TaskProgressRequest } from './gen/TaskProgressRequest'
import type { TaskProgressSnapshot } from './gen/TaskProgressSnapshot'
import type { TaskProgressEntry } from './gen/TaskProgressEntry'

// R10 synthetic presentation fixtures. The host owns production projections.
export const planStates = [
  'empty',
  'active',
  'done',
  'blocked',
  'stopped',
  'child',
  'unverified',
  'history',
] as const
export type PlanFixture = (typeof planStates)[number]
export function taskProgressFixture(request: TaskProgressRequest, state: PlanFixture): TaskProgressSnapshot {
  const manual = (
    id: string,
    title: string,
    status: string,
    note: string | null = null,
  ): TaskProgressEntry => ({
    id,
    title,
    status,
    note,
    kind: 'manual',
    stop_reason: null,
    in_flight: false,
    updated_event_id: 42,
    evidence: [],
  })
  const entries: TaskProgressEntry[] = []
  if (!['empty', 'unverified'].includes(state)) {
    entries.push(manual('task-1', 'Print the colour proof', 'done'))
    if (state === 'active' || state === 'history')
      entries.push(
        manual('task-2', 'Compare the paper labels', 'in_progress'),
        manual('task-3', 'Record the result', 'open'),
      )
    if (state === 'active' || state === 'blocked')
      entries.push(
        manual('task-4', 'Check the replacement cartridge', 'blocked', 'Waiting for the blue cartridge'),
      )
    if (state === 'stopped')
      entries.push({
        ...manual('task-5', 'Print an extra copy', 'stopped'),
        stop_reason: 'Owner withdrew the extra copy',
      })
    if (state === 'child')
      entries.push({
        ...manual('task-6', 'Read the paper label', 'interrupted'),
        kind: 'subagent',
        in_flight: null,
      })
  }
  const count = (status: string) => entries.filter((e) => e.kind === 'manual' && e.status === status).length
  return {
    project_root: request.expected_project_root,
    agent_id: request.agent_id,
    activation_root_turn_id: request.activation_root_turn_id,
    project_paused: false,
    availability: state === 'unverified' ? 'unverified' : 'ready',
    confirmed_event_id: entries.length ? 42 : null,
    entries,
    counts:
      state === 'unverified'
        ? null
        : {
            open: count('open'),
            in_progress: count('in_progress'),
            blocked: count('blocked'),
            done: count('done'),
            stopped: count('stopped'),
            children: state === 'child' ? 1 : 0,
            child_unfinished: state === 'child' ? 1 : 0,
          },
  }
}
export function mockTaskProgress(request: TaskProgressRequest) {
  const state = new URLSearchParams(location.search).get('mocktaskplan')
  const fixture = taskProgressFixture(request, planStates.find((key) => key === state) ?? 'empty')
  if (new URLSearchParams(location.search).has('mocklongplan') && fixture.entries[0]) {
    fixture.entries[0].title = 'Label proof — ' + 'LongPaperBatchNumber'.repeat(18)
    fixture.entries[0].note = 'Check the front and back of the paper proof. '.repeat(8)
  }
  return fixture
}
