// 轨迹导出（US54）：头部 ⋯ 菜单「导出轨迹」用（components B5，票 02）。
// 与时间线筛选条上的导出钮同口径：Tauri 走保存对话框 + export_events，浏览器 dev 合成 Blob 下载。
// 时间线那份带当前筛选档（Timeline.tsx doExport，票 05 改时间线时可改调本函数）；这里导出全量。
import { api, isTauri } from './api'
import { useUiStore } from './store'

const SAFE_PAYLOAD_KEYS = new Set(['action_id', 'agent_id', 'bytes', 'card_id', 'checkpoint_id', 'count', 'exit_code', 'executed', 'kind', 'message_id', 'outcome', 'reason', 'request_id', 'stage_id', 'state', 'status', 'success', 'target', 'turn_id', 'unfinished'])

/** Browser-dev export mirrors the core allowlist; it must not become a raw-payload bypass. */
export function sanitizeTraceEvent(event: { kind: string; payload: Record<string, unknown> }) {
  const payload: Record<string, unknown> = {}
  const omitted = new Set<string>()
  for (const [key, value] of Object.entries(event.payload ?? {})) {
    if (key === 'spilled') { omitted.add('spill_payload'); continue }
    if (!SAFE_PAYLOAD_KEYS.has(key)) {
      omitted.add(key === 'checkpoint' || key === 'request' || key === 'prompt' ? 'internal_request' : key === 'partial_text' || key === 'messages' || key === 'content' ? 'user_content' : 'non_whitelisted_field')
      continue
    }
    if (typeof value === 'object' && value !== null) { omitted.add('nested_payload'); continue }
    payload[key] = value
  }
  if (event.kind === 'system' && !Object.hasOwn(event.payload ?? {}, 'kind')) omitted.add('unknown_event_metadata')
  return { ...event, payload, omitted: [...omitted].sort() }
}

export const TRACE_FILE = 'hexagon-trace.json'

/** 导出轨迹；用户取消保存对话框返回 null，否则返回条数。 */
export async function exportTrace(kinds?: string[]): Promise<number | null> {
  const exportEpoch = useUiStore.getState().projectEpoch
  const exportRoot = useUiStore.getState().projectRoot
  if (isTauri) {
    const { save } = await import('@tauri-apps/plugin-dialog')
    const path = await save({ defaultPath: TRACE_FILE, filters: [{ name: 'JSON', extensions: ['json'] }] })
    if (!path) return null
    if (useUiStore.getState().projectEpoch !== exportEpoch || useUiStore.getState().projectRoot !== exportRoot) {
      throw new Error('Project changed during trace export')
    }
    return api.exportEvents({ path, kinds })
  }
  const items = await api.exportTimelineItems(kinds)
  const doc = {
    format: 'hexagon-trace-export', version: 2,
    payload_policy: 'versioned_safe_metadata_v1',
    content_scope: 'messages_and_safe_metadata; internal_requests_and_recovery_material_omitted',
    count: items.length, events: items.map((i) => ({ ...sanitizeTraceEvent(i.event), message: ['owner_message', 'agent_message'].includes(i.event.kind) ? i.message : null })),
  }
  const a = document.createElement('a')
  a.href = URL.createObjectURL(new Blob([JSON.stringify(doc, null, 2)], { type: 'application/json' }))
  a.download = TRACE_FILE
  a.click()
  URL.revokeObjectURL(a.href)
  return items.length
}
