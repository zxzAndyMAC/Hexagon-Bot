import { describe, expect, it } from 'vitest'
import { sanitizeTraceEvent } from './traceExport'

describe('ordinary trace export boundary', () => {
  it('keeps safe metadata but omits recovery, prompt, spill, and nested payloads', () => {
    const result = sanitizeTraceEvent({ kind: 'system', payload: {
      request_id: 'req-1',
      checkpoint: { prompt: 'INTERNAL' },
      prompt: 'IMAGE_PROMPT',
      spilled: '/project/.hexagon/spill/event.json',
      nested: { body: 'NESTED' },
    } })
    expect(result.payload).toEqual({ request_id: 'req-1' })
    expect(result.omitted).toEqual(['internal_request', 'non_whitelisted_field', 'spill_payload', 'unknown_event_metadata'])
    expect(JSON.stringify(result)).not.toContain('INTERNAL')
    expect(JSON.stringify(result)).not.toContain('IMAGE_PROMPT')
    expect(JSON.stringify(result)).not.toContain('NESTED')
  })

  it('uses metadata-only output for unknown events and does not associate a message', () => {
    const result = sanitizeTraceEvent({ kind: 'future_event', payload: { message_id: 7, content: 'PRIVATE' } })
    expect(result.payload).toEqual({ message_id: 7 })
    expect(result.omitted).toEqual(['user_content'])
  })
})
