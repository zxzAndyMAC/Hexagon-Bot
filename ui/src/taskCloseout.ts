import type { TFunction } from 'i18next'

// R11: this note describes host observations. Never turn self-reported progress into a result.
export function taskCloseoutNote(t: TFunction, payload: Record<string, unknown>) {
  const counts = payload.counts
  if (payload.availability !== 'ready' || !counts || typeof counts !== 'object')
    return t('taskPlan.closeoutUnknown')
  const c = counts as Record<string, unknown>
  if (
    !['open', 'in_progress', 'blocked', 'child_unfinished'].every(
      (k) => Number.isSafeInteger(c[k]) && Number(c[k]) >= 0,
    )
  )
    return t('taskPlan.closeoutUnknown')
  return t('taskPlan.closeoutRemaining', {
    open: Number(c.open) + Number(c.in_progress),
    blocked: c.blocked,
    children: c.child_unfinished,
  })
}
