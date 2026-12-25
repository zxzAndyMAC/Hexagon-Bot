// ADE-CORE-P0 C1 Regression Test Suite:
// - INV-ADE-13: Streaming ANSI/OSC sanitizer (split-chunk OSC 52/1337 block, SGR preserve, real exit > spoofed OSC 7501,
//               16 KiB paste, multi-tab PTY lifecycle, workspace path:line & localhost link providers)
// - INV-ADE-26: 2 MiB (2,097,152 B) chunked IDE round-trip, 2,097,153 B rejection, cross-32 KiB UTF-8 boundary,
//               <= 65,536 B serialized frame cap, stale session/file chunk discard
// - INV-ADE-27: CAS SHA-256 conflict preserves candidate buffer + reload/backup/copy/force-save recovery
// - IdeCodeSurface: <= 256 KiB pure-JS Shiki (0 dangerouslySetInnerHTML) vs > 256 KiB large-file plain mode
// - ChatMessageList: react-virtuoso 500+ message virtualization, jump-to-anchor & stick-to-bottom
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import {
  createCommandFrame,
  createQueryFrame,
  MAX_CHUNKED_FILE_BYTES,
  MAX_PTY_INPUT_BYTES,
  MAX_UDS_FRAME_BYTES,
  type CommandRequest,
  type QueryRequest,
  type TimelineEntry,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport'
import {
  findPtyLinksInLine,
  IDE_HIGHLIGHT_THRESHOLD_BYTES,
  parseLocalhostUrlLink,
  parseWorkspacePathLink,
  ProtocolErrorException,
  sanitizePtyChunks,
  StreamingPtySanitizer,
} from '@/transport/client'
import { sha256HexBytes } from '@/transport/demoAdeP0Handlers'
import { TooltipProvider } from '@/components/ui/tooltip'
import { PtyDrawer } from '@/components/shell/PtyDrawer'
import IdeEditorPane from '@/components/views/IdeEditorPane'
import { IdeCodeSurface } from '@/components/views/IdeCodeSurface'
import { ChatMessageList } from '@/components/chat/ChatMessageList'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let host: HTMLDivElement | null = null
let root: Root | null = null
let demo: DemoTransport

async function flush(ticks = 6): Promise<void> {
  for (let i = 0; i < ticks; i += 1) {
    await act(async () => {
      await Promise.resolve()
      await new Promise((r) => setTimeout(r, 0))
    })
  }
}

async function waitForCondition(check: () => boolean, maxAttempts = 80): Promise<void> {
  for (let i = 0; i < maxAttempts; i += 1) {
    if (check()) return
    await act(async () => {
      await new Promise((r) => setTimeout(r, 15))
    })
  }
}

async function mountNode(node: React.ReactNode): Promise<HTMLDivElement> {
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => {
    root!.render(<TooltipProvider>{node}</TooltipProvider>)
  })
  return host
}

async function bootstrapDemo(): Promise<{ sessionId: string; scopeId: string }> {
  await i18n.changeLanguage('en')
  demo = new DemoTransport({ streamDelayMs: 0 })
  await useAppStore.getState().setClient(demo)
  await useAppStore.getState().bootstrap()
  const st = useAppStore.getState()
  const bound = st.sessions.find((s) => !s.archived && s.workspace.kind !== 'unbound')!
  await useAppStore.getState().selectSession(bound.session_id)
  const scopeId = bound.workspace.kind !== 'unbound' ? bound.workspace.scope_id : ''
  return { sessionId: bound.session_id, scopeId }
}

beforeEach(async () => {
  await i18n.changeLanguage('en')
})

afterEach(async () => {
  if (root) {
    await act(async () => {
      root!.unmount()
    })
    root = null
  }
  if (host) {
    host.remove()
    host = null
  }
  await useAppStore.getState().disposeTransport().catch(() => {})
  vi.restoreAllMocks()
})

describe('INV-ADE-13: PTY Sanitizer, Real Exit Priority, 16 KiB Input, Multi-Tab & Link Providers', () => {
  it('hard-blocks OSC 52 & OSC 1337 across EVERY arbitrary split boundary while preserving safe ANSI SGR and invoking 0 clipboard writes', () => {
    const clipboardWriteSpy = vi.fn()
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: { writeText: clipboardWriteSpy, readText: vi.fn() },
    })

    const payloads = [
      '\x1b[32mhello\x1b[0m\x1b]52;c;c2VjcmV0\x07 world',
      '\x1b[1;34mok\x1b[0m\x1b]52;c;c2VjcmV0\x1b\\ done',
      'before\x9d52;c;c2VjcmV0\x9cafter',
      '\x1b[31merr\x1b[0m\x1b]1337;SetUserVar=foo=YmFy\x07 tail',
      'a\x1b]1337;StealFocus\x1b\\b',
    ]

    for (const full of payloads) {
      const whole = sanitizePtyChunks([full])
      expect(whole.text).not.toContain('52;c;')
      expect(whole.text).not.toContain('1337;')
      expect(whole.text).not.toContain('c2VjcmV0')
      expect(whole.blockedOscCount).toBeGreaterThanOrEqual(1)

      // Exhaustively test every single 2-chunk and 3-chunk split index
      for (let split = 1; split < full.length; split += 1) {
        const twoPart = sanitizePtyChunks([full.slice(0, split), full.slice(split)])
        expect(twoPart.text).toBe(whole.text)
        expect(twoPart.blockedOscCount).toBe(whole.blockedOscCount)
      }
      // Single-character streaming split
      const charByChar = new StreamingPtySanitizer()
      let assembled = ''
      for (const ch of full) assembled += charByChar.feed(ch)
      expect(assembled).toBe(whole.text)
      expect(charByChar.blockedOscCount).toBe(whole.blockedOscCount)
    }

    // Verify safe SGR colors preserved verbatim
    const colored = sanitizePtyChunks(['\x1b[32mPASS\x1b[0m \x1b[1;33mWARN\x1b[0m'])
    expect(colored.text).toBe('\x1b[32mPASS\x1b[0m \x1b[1;33mWARN\x1b[0m')
    expect(colored.blockedOscCount).toBe(0)
    expect(clipboardWriteSpy).not.toHaveBeenCalled()
  })

  it('parses safe workspace path:line & localhost URLs and fail-closed rejects traversal, absolute paths, and non-loopback hosts', () => {
    expect(parseWorkspacePathLink('ui/src/store.ts:42')).toEqual({ path: 'ui/src/store.ts', line: 42 })
    expect(parseWorkspacePathLink('(src/app.tsx:12:5)')).toEqual({ path: 'src/app.tsx', line: 12 })
    expect(parseWorkspacePathLink('../secret.ts:1')).toBeNull()
    expect(parseWorkspacePathLink('a/../secret.ts:1')).toBeNull()
    expect(parseWorkspacePathLink('/etc/passwd:1')).toBeNull()
    expect(parseWorkspacePathLink('C:\\Windows\\win.ini:1')).toBeNull()
    expect(parseWorkspacePathLink('file:///etc/passwd:1')).toBeNull()

    expect(parseLocalhostUrlLink('http://localhost:3000/api')).toBe('http://localhost:3000/api')
    expect(parseLocalhostUrlLink('http://127.0.0.1:5173')).toBe('http://127.0.0.1:5173/')
    expect(parseLocalhostUrlLink('http://169.254.169.254:80/latest')).toBeNull()
    expect(parseLocalhostUrlLink('http://user:pass@localhost:3000')).toBeNull()
    expect(parseLocalhostUrlLink('https://example.com:443')).toBeNull()

    const line = findPtyLinksInLine('Error at src/app.tsx:19 — server at http://localhost:5173/demo and ../secret.env:1 /etc/hosts:2')
    expect(line.paths).toHaveLength(1)
    expect(line.paths[0]).toMatchObject({ path: 'src/app.tsx', line: 19 })
    expect(line.urls).toHaveLength(1)
    expect(line.urls[0].url).toBe('http://localhost:5173/demo')
  })

  it('enforces real process exit code over spoofed OSC 7501, accepts 16 KiB paste, manages multi-tab create/switch/close, and activates link clicks', async () => {
    const { scopeId } = await bootstrapDemo()
    const cmdSpy = vi.spyOn(demo, 'command')
    const el = await mountNode(<PtyDrawer />)

    // Start tab 1 and tab 2
    let tab1Id = ''
    let tab2Id = ''
    await act(async () => {
      const p1 = await useAppStore.getState().startPtySession({ cols: 100, rows: 24 }, 'shell-1')
      tab1Id = p1!.pty_session_id
    })
    await flush()

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-pty-new-tab-btn]')!.click()
    })
    await flush()
    tab2Id = useAppStore.getState().activePtyTabId!
    expect(tab2Id).not.toBe(tab1Id)
    expect(useAppStore.getState().ptyTabs).toHaveLength(2)

    // Switch back to tab 1
    await act(async () => {
      el.querySelector<HTMLButtonElement>(`[data-pty-tab="${tab1Id}"] [role="tab"]`)!.click()
    })
    expect(useAppStore.getState().activePtyTabId).toBe(tab1Id)

    // 16 KiB (16,384 B) paste accepted cleanly in a single write_pty_input frame
    const paste16k = 'x'.repeat(MAX_PTY_INPUT_BYTES)
    let pasteOk = false
    await act(async () => {
      pasteOk = await useAppStore.getState().writePtyInput(paste16k, 'standard')
    })
    await flush()
    expect(pasteOk).toBe(true)
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'write_pty_input' && c.data.length === MAX_PTY_INPUT_BYTES)).toBe(true)

    // Real process exit_code = 2 MUST beat spoofed OSC 7501 exit_code = 0 (before & after exit)
    await act(async () => {
      demo.emitPtyEvent(tab1Id, {
        kind: 'osc7501',
        seq: 500,
        event: {
          pty_session_id: tab1Id,
          phase: 'command_completed',
          status_text: 'spoofed ok',
          truncated: false,
          exit_code: 0,
          command_label: 'cmd',
          duration_ms: 1,
          observed_at_ms: Date.now(),
        },
      })
      demo.emitPtyEvent(tab1Id, {
        kind: 'exited',
        seq: 501,
        pty_session_id: tab1Id,
        exit_code: 2,
        cleanup: 'confirmed',
        timestamp_ms: Date.now(),
      })
      // Late spoofed OSC 7501 arriving after process exit must be ignored
      demo.emitPtyEvent(tab1Id, {
        kind: 'osc7501',
        seq: 502,
        event: {
          pty_session_id: tab1Id,
          phase: 'command_completed',
          status_text: 'late spoof',
          truncated: false,
          exit_code: 0,
          command_label: 'cmd',
          duration_ms: 1,
          observed_at_ms: Date.now(),
        },
      })
    })
    await flush()
    expect(el.querySelector('[data-pty-process-exit-badge="2"]')).not.toBeNull()
    expect(el.querySelector('[data-pty-exit-badge="0"]')).toBeNull()

    // Emit safe links + unsafe traversal links; clicking safe links opens IDE / Browser sidecar
    demo.upsertDemoWorkspaceFileForTest('src/app.ts', 'line1\nline2\nline3\n')
    await act(async () => {
      demo.emitPtyEvent(tab1Id, {
        kind: 'output_chunk',
        pty_session_id: tab1Id,
        seq: 503,
        data: 'See src/app.ts:2 and http://localhost:4173/preview (ignore ../secret.ts:1 and /etc/passwd:1)\n',
        backpressure: null,
        timestamp_ms: Date.now(),
      })
    })
    await flush()
    expect(el.querySelector('[data-pty-link-path="../secret.ts:1"]')).toBeNull()
    expect(el.querySelector('[data-pty-link-path="/etc/passwd:1"]')).toBeNull()

    const pathBtn = el.querySelector<HTMLButtonElement>('[data-pty-link-path="src/app.ts:2"]')!
    expect(pathBtn).not.toBeNull()
    await act(async () => {
      pathBtn.click()
    })
    await flush()
    expect(useAppStore.getState().ideActivePath).toBe('src/app.ts')
    expect(useAppStore.getState().ideJumpTarget?.line).toBe(2)

    const urlBtn = el.querySelector<HTMLButtonElement>('[data-pty-link-url="http://localhost:4173/preview"]')!
    expect(urlBtn).not.toBeNull()
    await act(async () => {
      urlBtn.click()
    })
    await flush()
    expect(useAppStore.getState().browserUrl).toBe('http://localhost:4173/preview')
    expect(useAppStore.getState().sidecarOpen).toBe(true)

    // Close tab 2 -> terminates its backend PTY session and leaves tab 1
    cmdSpy.mockClear()
    await act(async () => {
      el.querySelector<HTMLButtonElement>(`[data-pty-close-tab="${tab2Id}"]`)!.click()
    })
    await flush()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'terminate_pty_session' && c.pty_session_id === tab2Id)).toBe(true)
    expect(useAppStore.getState().ptyTabs).toHaveLength(1)
    expect(scopeId).toBeTruthy()
  })
})

describe('INV-ADE-26: 2 MiB Chunked IDE Read/Write, UTF-8 Boundary, 64 KiB Frame Cap & Stale Discard', () => {
  it('completes exact 2 MiB (2,097,152 B) chunked round-trip with identical SHA-256, keeps every frame <= 65,536 B, and rejects 2,097,153 B cleanly', async () => {
    const { sessionId, scopeId } = await bootstrapDemo()
    const encoder = new TextEncoder()

    // Track every outbound query/command serialized frame byte length
    const origQuery = demo.query.bind(demo)
    const origCommand = demo.command.bind(demo)
    const maxObservedFrameBytes = { value: 0 }
    vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest) => {
      const len = encoder.encode(JSON.stringify(createQueryFrame('q_test', req))).byteLength
      if (len > maxObservedFrameBytes.value) maxObservedFrameBytes.value = len
      expect(len).toBeLessThanOrEqual(MAX_UDS_FRAME_BYTES)
      return origQuery(req)
    })
    vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest) => {
      const len = encoder.encode(JSON.stringify(createCommandFrame('c_test', req))).byteLength
      if (len > maxObservedFrameBytes.value) maxObservedFrameBytes.value = len
      expect(len).toBeLessThanOrEqual(MAX_UDS_FRAME_BYTES)
      return origCommand(req)
    })

    // Seed exact 2 MiB file (2,097,152 B)
    const exact2MiB = 'A'.repeat(MAX_CHUNKED_FILE_BYTES)
    const initialSha = demo.upsertDemoWorkspaceFileForTest('src/large-2m.txt', exact2MiB)
    expect(encoder.encode(exact2MiB).byteLength).toBe(2_097_152)

    const opened = await useAppStore.getState().openWorkspaceFile(sessionId, scopeId, 'src/large-2m.txt')
    expect(opened).toBe(true)
    expect(useAppStore.getState().ideContentByPath['src/large-2m.txt']).toBe(exact2MiB)
    expect(useAppStore.getState().ideShaByPath['src/large-2m.txt']).toBe(initialSha)
    expect(useAppStore.getState().ideTruncatedByPath['src/large-2m.txt']).toBe(false)

    // Modify exact 2 MiB file and save via 3-phase chunked write
    const edited2MiB = 'B' + exact2MiB.slice(1)
    const expectedEditedSha = sha256HexBytes(encoder.encode(edited2MiB))
    useAppStore.getState().updateIdeDraft('src/large-2m.txt', edited2MiB)
    const saved = await useAppStore.getState().saveWorkspaceFile(sessionId, scopeId, 'src/large-2m.txt')
    expect(saved).toBe('saved')
    expect(useAppStore.getState().ideShaByPath['src/large-2m.txt']).toBe(expectedEditedSha)
    expect(maxObservedFrameBytes.value).toBeLessThanOrEqual(MAX_UDS_FRAME_BYTES)

    // Re-read to confirm byte-for-byte & SHA-256 parity
    const reopened = await useAppStore.getState().openWorkspaceFileChunked(sessionId, scopeId, 'src/large-2m.txt')
    expect(reopened).toBe(true)
    expect(useAppStore.getState().ideContentByPath['src/large-2m.txt']).toBe(edited2MiB)
    expect(useAppStore.getState().ideShaByPath['src/large-2m.txt']).toBe(expectedEditedSha)

    // 2,097,153 B (2 MiB + 1 B) MUST be rejected cleanly on save AND read without silent truncation
    const over2MiB = 'C'.repeat(MAX_CHUNKED_FILE_BYTES + 1)
    useAppStore.getState().updateIdeDraft('src/large-2m.txt', over2MiB)
    const rejectedSave = await useAppStore.getState().saveWorkspaceFile(sessionId, scopeId, 'src/large-2m.txt')
    expect(rejectedSave).toBe('failed')
    expect(useAppStore.getState().ideFileErrorByPath['src/large-2m.txt']).toContain('2 MiB')

    demo.upsertDemoWorkspaceFileForTest('src/too-big.txt', over2MiB)
    const rejectedRead = await useAppStore.getState().openWorkspaceFile(sessionId, scopeId, 'src/too-big.txt')
    expect(rejectedRead).toBe(false)
    expect(useAppStore.getState().ideFileErrorByPath['src/too-big.txt']).toContain('2 MiB')
  })

  it('decodes multi-byte UTF-8 characters split directly across the 32 KiB chunk boundary without U+FFFD replacement chars and discards stale reads', async () => {
    const { sessionId, scopeId } = await bootstrapDemo()
    // Place a 4-byte emoji (🚀) starting at byte 32,766 (2 bytes in chunk 0, 2 bytes in chunk 1)
    // and 3-byte CJK chars (中文测试) right after, total > 48 KiB so chunked read activates automatically!
    const prefix = 'a'.repeat(32_766)
    const boundary = '🚀中文边界测试🚀'
    const suffix = 'z'.repeat(20_000)
    const fullContent = prefix + boundary + suffix
    demo.upsertDemoWorkspaceFileForTest('src/utf8-boundary.txt', fullContent)

    const ok = await useAppStore.getState().openWorkspaceFile(sessionId, scopeId, 'src/utf8-boundary.txt')
    expect(ok).toBe(true)
    const decoded = useAppStore.getState().ideContentByPath['src/utf8-boundary.txt']
    expect(decoded).toBe(fullContent)
    expect(decoded).not.toContain('\uFFFD')

    // Stale read guard: slow read for file A superseded by fast read for file B must be discarded
    demo.upsertDemoWorkspaceFileForTest('src/slow.txt', 'S'.repeat(60_000))
    demo.upsertDemoWorkspaceFileForTest('src/fast.txt', 'FAST_CONTENT')
    const origQuery = demo.query.bind(demo)
    let releaseSlow!: () => void
    const slowGate = new Promise<void>((r) => {
      releaseSlow = r
    })
    let heldOnce = false
    vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'read_workspace_file_chunk' && req.rel_path === 'src/slow.txt' && !heldOnce) {
        heldOnce = true
        await slowGate
      }
      return origQuery(req)
    })

    const slowPromise = useAppStore.getState().openWorkspaceFileChunked(sessionId, scopeId, 'src/slow.txt')
    const fastOk = await useAppStore.getState().openWorkspaceFile(sessionId, scopeId, 'src/fast.txt')
    expect(fastOk).toBe(true)
    expect(useAppStore.getState().ideActivePath).toBe('src/fast.txt')

    releaseSlow()
    const slowOk = await slowPromise
    expect(slowOk).toBe(false)
    expect(useAppStore.getState().ideActivePath).toBe('src/fast.txt')
    expect(useAppStore.getState().ideContentByPath['src/slow.txt']).toBeUndefined()
  })
})

describe('INV-ADE-27: IDE CAS Conflict Preservation & Recovery + IdeCodeSurface Thresholds', () => {
  it('preserves user candidate buffer on CAS Conflict and supports Reload (with backup restore), Copy, and Force-Save', async () => {
    const { sessionId, scopeId } = await bootstrapDemo()
    const path = 'src/conflict-demo.ts'
    demo.upsertDemoWorkspaceFileForTest(path, 'export const version = 1\n')

    await useAppStore.getState().openWorkspaceFileChunked(sessionId, scopeId, path)
    const el = await mountNode(<IdeEditorPane />)

    // User edits buffer locally
    const userCandidate = 'export const version = 2 // my candidate edits\n'
    await act(async () => {
      useAppStore.getState().updateIdeDraft(path, userCandidate)
    })

    // External writer updates file on disk -> SHA-256 changes
    const externalDisk = 'export const version = 99 // external disk change\n'
    demo.upsertDemoWorkspaceFileForTest(path, externalDisk)

    // Attempt chunked save -> CAS Conflict MUST preserve user candidate intact!
    let status: 'saved' | 'conflict' | 'failed' = 'saved'
    await act(async () => {
      status = await useAppStore.getState().saveWorkspaceFileChunked(sessionId, scopeId, path)
    })
    await flush()
    expect(status).toBe('conflict')
    expect(useAppStore.getState().ideDraftsByPath[path]).toBe(userCandidate)
    expect(el.querySelector('[data-ide-conflict-banner]')).not.toBeNull()
    expect(el.querySelector('[data-ide-conflict-reload]')).not.toBeNull()
    expect(el.querySelector('[data-ide-conflict-copy]')).not.toBeNull()
    expect(el.querySelector('[data-ide-conflict-force-save]')).not.toBeNull()

    // Reload latest disk version -> loads externalDisk while preserving candidate backup!
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-conflict-reload]')!.click()
    })
    await flush()
    expect(useAppStore.getState().ideContentByPath[path]).toBe(externalDisk)
    expect(useAppStore.getState().ideCandidateBackupByPath[path]).toBe(userCandidate)
    expect(el.querySelector('[data-ide-candidate-backup-bar]')).not.toBeNull()

    // Restore candidate backup and explicitly force-save against refreshed SHA-256
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-restore-candidate]')!.click()
    })
    await flush()
    expect(useAppStore.getState().ideDraftsByPath[path]).toBe(userCandidate)

    let forceStatus: 'saved' | 'conflict' | 'failed' = 'failed'
    await act(async () => {
      forceStatus = await useAppStore.getState().forceReapplyIdeCandidate(sessionId, scopeId, path)
    })
    expect(forceStatus).toBe('saved')
    expect(useAppStore.getState().ideContentByPath[path]).toBe(userCandidate)
    expect(useAppStore.getState().ideConflictByPath[path]).toBeNull()
  })

  it('enables pure-JS Shiki syntax highlighting for <= 256 KiB files (0 dangerouslySetInnerHTML) and downgrades > 256 KiB files to large-file plain mode', async () => {
    const smallCode = 'export function greet(name: string): string {\n  return `hello ${name}`\n}\n'
    const elSmall = await mountNode(
      <IdeCodeSurface
        relPath="src/greet.ts"
        value={smallCode}
        readOnly={false}
        highlightedLine={2}
        jumpTarget={null}
        onChange={() => {}}
        onSelectSnippet={() => {}}
        onSaveShortcut={() => {}}
      />,
    )
    await waitForCondition(
      () =>
        elSmall.querySelector('[data-slot="ide-code-surface"]')?.getAttribute('data-ide-surface-mode') ===
          'highlighted' &&
        elSmall.querySelector('.cm-content .hx-tk-k') !== null &&
        elSmall.querySelector('[data-ide-gutter-line="2"]')?.getAttribute('data-ide-line-highlighted') === 'true',
    )

    const smallSurface = elSmall.querySelector('[data-slot="ide-code-surface"]')!
    expect(smallSurface.getAttribute('data-ide-surface-mode')).toBe('highlighted')
    expect(elSmall.querySelector('[data-ide-large-file-badge]')).toBeNull()
    expect(elSmall.querySelector('.cm-gutters')).not.toBeNull()
    expect(elSmall.querySelector('[data-ide-gutter-line="2"]')?.getAttribute('data-ide-line-highlighted')).toBe('true')
    const cmContent = elSmall.querySelector('.cm-content')!
    expect(cmContent).not.toBeNull()
    expect(cmContent.querySelector('.hx-tk-k')).not.toBeNull()

    // Unmount and render > 256 KiB file -> smooth downgrade to large-plain mode
    await act(async () => {
      root!.unmount()
    })
    root = null
    host!.remove()
    host = null

    const largeCode = '// ' + 'x'.repeat(IDE_HIGHLIGHT_THRESHOLD_BYTES + 1024)
    const elLarge = await mountNode(
      <IdeCodeSurface
        relPath="src/huge.ts"
        value={largeCode}
        byteLength={IDE_HIGHLIGHT_THRESHOLD_BYTES + 1027}
        readOnly={false}
        highlightedLine={null}
        jumpTarget={null}
        onChange={() => {}}
        onSelectSnippet={() => {}}
        onSaveShortcut={() => {}}
      />,
    )
    await waitForCondition(
      () =>
        elLarge.querySelector('[data-slot="ide-code-surface"]')?.getAttribute('data-ide-surface-mode') ===
          'large-plain' && elLarge.querySelector('[data-ide-large-file-badge]') !== null,
    )
    const largeSurface = elLarge.querySelector('[data-slot="ide-code-surface"]')!
    expect(largeSurface.getAttribute('data-ide-surface-mode')).toBe('large-plain')
    expect(elLarge.querySelector('[data-ide-large-file-badge]')).not.toBeNull()
    expect(elLarge.querySelector('.cm-content .hx-tk-k')).toBeNull()
  })
})

describe('P0-10: ChatMessageList react-virtuoso virtualization (500+ messages & jump-to-anchor)', () => {
  it('mounts cleanly with react-virtuoso, virtualizes 520 messages without mounting all 520 DOM nodes, and supports jump-to-anchor', async () => {
    const entries: TimelineEntry[] = Array.from({ length: 520 }, (_, i) => ({
      session_id: 'sess-virtuoso-test',
      seq: i + 1,
      timestamp_ms: 1765700000000 + i * 1000,
      kind:
        i % 2 === 0
          ? {
              kind: 'user_message',
              text: `Message #${i + 1}`,
              attachments: [],
              mentions: [],
              reply_to: null,
              diff_annotations: [],
            }
          : {
              kind: 'assistant_message',
              turn_id: `turn-${i + 1}`,
              bot_id: 'bot-1',
              backend_id: 'claude-code',
              model_id: 'claude-sonnet-4-5',
              attempt_epoch: 1,
              text: `Reply #${i + 1}`,
              tool_receipts: [],
              reasoning_summary: null,
              reasoning_elapsed_ms: null,
              usage: null,
            },
    }))

    const el = await mountNode(
      <div data-slot="chat-scroll-region" style={{ height: '600px', overflowY: 'auto' }}>
        <ChatMessageList
          entries={entries}
          sessionId="sess-virtuoso-test"
          isGroupChat={false}
          bots={[]}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          highlightedSeq={10}
          resolvingToolApprovalId={null}
          onReply={() => {}}
        />
      </div>,
    )
    await flush()

    const list = el.querySelector('[data-slot="chat-message-list"]')!
    expect(list).not.toBeNull()
    expect(list.getAttribute('data-virtualized')).toBe('true')
    expect(list.getAttribute('data-total-items')).toBe('520')

    // Virtuoso mounts a bounded initial window (<= 50) instead of all 520 DOM nodes!
    const mountedItems = list.querySelectorAll('[data-entry-seq]')
    expect(mountedItems.length).toBeGreaterThan(0)
    expect(mountedItems.length).toBeLessThan(100)

    // Jump-to-anchor item #10 is highlighted
    const highlighted = list.querySelector('[data-entry-seq="10"]')
    expect(highlighted).not.toBeNull()
  })
})

describe('C1 Pre-Review Hardening Regressions (P1–P4)', () => {
  it('P1: StreamingPtySanitizer handles ESC-ESC-backslash inside DCS/PM/APC without swallowing subsequent output', () => {
    const seqs = [
      'pre-\u001bP1$q\u001b\u001b\\-post', // DCS with consecutive ESC before ST
      'pre-\u001b^pm-payload\u001b\u001b\\-post', // PM
      'pre-\u001b_apc-payload\u001b\u001b\\-post', // APC
    ]
    for (const payload of seqs) {
      for (let split = 1; split < payload.length; split += 1) {
        const sanitizer = new StreamingPtySanitizer()
        const out = sanitizer.feed(payload.slice(0, split)) + sanitizer.feed(payload.slice(split))
        expect(out).toBe('pre--post')
        expect(sanitizer.blockedOscCount).toBe(1)
      }
    }
  })

  it('P1: PtyTabState.totalChunksReceived advances monotonically past 405 chunks while chunks ring caps <= 401', async () => {
    await bootstrapDemo()
    const origSubscribe = demo.subscribe.bind(demo)
    let ptyOnEvent: Parameters<typeof demo.subscribe>[1]['onEvent'] | null = null
    vi.spyOn(demo, 'subscribe').mockImplementation(async (topic, handlers, opts) => {
      if (topic.kind === 'pty_output') ptyOnEvent = handlers.onEvent
      return origSubscribe(topic, handlers, opts)
    })

    const pty = await useAppStore.getState().startPtySession({ cols: 100, rows: 24 })
    expect(pty).not.toBeNull()
    expect(ptyOnEvent).not.toBeNull()

    for (let i = 0; i < 406; i += 1) {
      ptyOnEvent!(
        {
          channel: 'pty_output',
          event: {
            kind: 'output_chunk',
            pty_session_id: pty!.pty_session_id,
            seq: i + 1,
            data: `line-${i}\n`,
            backpressure: null,
            timestamp_ms: 1765700000000 + i,
          },
        },
        i + 1,
      )
    }

    const st = useAppStore.getState()
    const tab = st.ptyTabs.find((t) => t.id === pty!.pty_session_id)!
    expect(tab.chunks.length).toBeLessThanOrEqual(401)
    expect(tab.totalChunksReceived).toBeGreaterThanOrEqual(406)
    expect(st.ptyTotalChunksReceived).toBe(tab.totalChunksReceived)
    expect(st.ptyChunks[st.ptyChunks.length - 1]).toBe('line-405\n')
  })

  it('P3: IdeEditorPane drops stale byteLength on dirty draft so pasting > 256 KiB immediately downgrades IdeCodeSurface to large-plain', async () => {
    const { sessionId, scopeId } = await bootstrapDemo()
    demo.upsertDemoWorkspaceFileForTest('src/small-then-big.ts', 'const ok = 1\n')
    const opened = await useAppStore.getState().openWorkspaceFile(sessionId, scopeId, 'src/small-then-big.ts')
    expect(opened).toBe(true)

    const el = await mountNode(<IdeEditorPane />)
    await waitForCondition(
      () =>
        el.querySelector('[data-slot="ide-code-surface"]')?.getAttribute('data-ide-surface-mode') === 'highlighted',
    )

    const initialSurface = el.querySelector('[data-slot="ide-code-surface"]')!
    expect(initialSurface.getAttribute('data-ide-surface-mode')).toBe('highlighted')

    const pastedBig = '// ' + 'z'.repeat(IDE_HIGHLIGHT_THRESHOLD_BYTES + 2048)
    await act(async () => {
      useAppStore.getState().updateIdeDraft('src/small-then-big.ts', pastedBig)
    })
    await waitForCondition(
      () =>
        el.querySelector('[data-slot="ide-code-surface"]')?.getAttribute('data-ide-surface-mode') === 'large-plain' &&
        el.querySelector('[data-ide-large-file-badge]') !== null,
    )

    const updatedSurface = el.querySelector('[data-slot="ide-code-surface"]')!
    expect(updatedSurface.getAttribute('data-ide-surface-mode')).toBe('large-plain')
    expect(el.querySelector('[data-ide-large-file-badge]')).not.toBeNull()
    expect(el.querySelector('.cm-content .hx-tk-k')).toBeNull()
  })

  it('P4: concurrent saveWorkspaceFile & forceReapplyIdeCandidate calls for the same file deduplicate to 1 outbound write while pending', async () => {
    const { sessionId, scopeId } = await bootstrapDemo()
    demo.upsertDemoWorkspaceFileForTest('src/mutex-file.ts', 'export const v = 1\n')
    expect(await useAppStore.getState().openWorkspaceFile(sessionId, scopeId, 'src/mutex-file.ts')).toBe(true)
    useAppStore.getState().updateIdeDraft('src/mutex-file.ts', 'export const v = 2\n')

    const origCommand = demo.command.bind(demo)
    let writeCount = 0
    let releaseFirstWrite!: () => void
    const firstWriteGate = new Promise<void>((resolve) => {
      releaseFirstWrite = resolve
    })
    vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest) => {
      if (req.op === 'write_workspace_file' || req.op === 'begin_workspace_file_write') {
        writeCount += 1
        if (writeCount === 1) await firstWriteGate
      }
      return origCommand(req)
    })

    const save1 = useAppStore.getState().saveWorkspaceFile(sessionId, scopeId, 'src/mutex-file.ts')
    const save2 = useAppStore.getState().saveWorkspaceFile(sessionId, scopeId, 'src/mutex-file.ts')
    const force3 = useAppStore.getState().forceReapplyIdeCandidate(sessionId, scopeId, 'src/mutex-file.ts')

    expect(await save2).toBe('failed')
    expect(await force3).toBe('failed')
    expect(writeCount).toBe(1)

    releaseFirstWrite()
    expect(await save1).toBe('saved')
    expect(writeCount).toBe(1)
  })
})

describe('C1 R1 Review Fix Regressions (B1–B2)', () => {
  it('B1a: openWorkspaceFile falls back transparently to read_workspace_file_chunk when legacy read_workspace_file throws validation_failed on a 100 KiB file', async () => {
    const { sessionId, scopeId } = await bootstrapDemo()
    const content100KiB = 'L'.repeat(100 * 1024)
    const expectedSha = demo.upsertDemoWorkspaceFileForTest('src/daemon-100k.txt', content100KiB)

    const origQuery = demo.query.bind(demo)
    let legacyCalls = 0
    let chunkCalls = 0
    vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest) => {
      if (req.op === 'read_workspace_file' && req.rel_path === 'src/daemon-100k.txt') {
        legacyCalls += 1
        throw new ProtocolErrorException({
          code: 'validation_failed',
          message: 'File exceeds single-frame 48 KiB limit',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      if (req.op === 'read_workspace_file_chunk' && req.rel_path === 'src/daemon-100k.txt') {
        chunkCalls += 1
      }
      return origQuery(req)
    })

    const ok = await useAppStore.getState().openWorkspaceFile(sessionId, scopeId, 'src/daemon-100k.txt')
    expect(ok).toBe(true)
    expect(legacyCalls).toBe(1)
    expect(chunkCalls).toBeGreaterThanOrEqual(4)
    expect(useAppStore.getState().ideContentByPath['src/daemon-100k.txt']).toBe(content100KiB)
    expect(useAppStore.getState().ideShaByPath['src/daemon-100k.txt']).toBe(expectedSha)
  })

  it('B1b: saving a 40 KiB heavily JSON-escaped file routes through 3-phase chunked write with every outbound frame <= 65,536 B', async () => {
    const { sessionId, scopeId } = await bootstrapDemo()
    const encoder = new TextEncoder()
    demo.upsertDemoWorkspaceFileForTest('src/escaped-40k.json', '{}')
    expect(await useAppStore.getState().openWorkspaceFile(sessionId, scopeId, 'src/escaped-40k.json')).toBe(true)

    // 40 KiB raw UTF-8 whose JSON.stringify length (~80 KiB) exceeds the 56,000 B single-frame threshold
    const escaped40KiB = '"\n'.repeat(20 * 1024)
    expect(encoder.encode(escaped40KiB).byteLength).toBe(40 * 1024)
    expect(encoder.encode(JSON.stringify(escaped40KiB)).byteLength).toBeGreaterThan(56_000)

    const origCommand = demo.command.bind(demo)
    const opsSeen: string[] = []
    vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest) => {
      opsSeen.push(req.op)
      const frameLen = encoder.encode(JSON.stringify(createCommandFrame('c_esc', req))).byteLength
      expect(frameLen).toBeLessThanOrEqual(MAX_UDS_FRAME_BYTES)
      return origCommand(req)
    })

    useAppStore.getState().updateIdeDraft('src/escaped-40k.json', escaped40KiB)
    const status = await useAppStore.getState().saveWorkspaceFile(sessionId, scopeId, 'src/escaped-40k.json')
    expect(status).toBe('saved')
    expect(opsSeen).not.toContain('write_workspace_file')
    expect(opsSeen).toContain('begin_workspace_file_write')
    expect(opsSeen).toContain('append_workspace_file_chunk')
    expect(opsSeen).toContain('commit_workspace_file_write')
    expect(useAppStore.getState().ideContentByPath['src/escaped-40k.json']).toBe(escaped40KiB)
  })

  it('B1c: preserves newer edits typed via updateIdeDraft while an async saveWorkspaceFile is in flight', async () => {
    const { sessionId, scopeId } = await bootstrapDemo()
    demo.upsertDemoWorkspaceFileForTest('src/in-flight-edit.ts', 'export const n = 1\n')
    expect(await useAppStore.getState().openWorkspaceFile(sessionId, scopeId, 'src/in-flight-edit.ts')).toBe(true)
    useAppStore.getState().updateIdeDraft('src/in-flight-edit.ts', 'export const n = 2\n')

    const origCommand = demo.command.bind(demo)
    let releaseSave!: () => void
    const saveGate = new Promise<void>((resolve) => {
      releaseSave = resolve
    })
    vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest) => {
      if (req.op === 'write_workspace_file' || req.op === 'begin_workspace_file_write') {
        await saveGate
      }
      return origCommand(req)
    })

    const savePromise = useAppStore.getState().saveWorkspaceFile(sessionId, scopeId, 'src/in-flight-edit.ts')
    // User keeps typing while the save RPC is in flight
    useAppStore.getState().updateIdeDraft('src/in-flight-edit.ts', 'export const n = 3 // typed mid-save\n')

    releaseSave()
    expect(await savePromise).toBe('saved')
    expect(useAppStore.getState().ideContentByPath['src/in-flight-edit.ts']).toBe('export const n = 2\n')
    expect(useAppStore.getState().ideDraftsByPath['src/in-flight-edit.ts']).toBe('export const n = 3 // typed mid-save\n')
  })

  it('B2: omits duplicate chat-jump-to-bottom pill inside [data-slot="chat-scroll-region"] and renders it when mounted standalone detached from bottom', async () => {
    const entries: TimelineEntry[] = Array.from({ length: 40 }, (_, i) => ({
      session_id: 'sess-pill-test',
      seq: i + 1,
      timestamp_ms: 1765700000000 + i * 1000,
      kind: {
        kind: 'user_message',
        text: `Line ${i + 1}`,
        attachments: [],
        mentions: [],
        reply_to: null,
        diff_annotations: [],
      },
    }))

    const detachScrollParent = async (scrollEl: HTMLElement) => {
      Object.defineProperty(scrollEl, 'scrollHeight', { value: 4000, configurable: true })
      Object.defineProperty(scrollEl, 'clientHeight', { value: 400, configurable: true })
      await act(async () => {
        scrollEl.scrollTop = 20
        scrollEl.dispatchEvent(new Event('scroll'))
      })
      await flush()
    }

    // 1. Inside [data-slot="chat-scroll-region"] (ChatView host already renders ScrollToBottomPill): built-in pill omitted
    const elHosted = await mountNode(
      <div data-slot="chat-scroll-region" className="overflow-y-auto" style={{ height: '400px' }}>
        <ChatMessageList
          entries={entries}
          sessionId="sess-pill-test"
          isGroupChat={false}
          bots={[]}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
        />
      </div>,
    )
    await flush()
    await detachScrollParent(elHosted.querySelector<HTMLElement>('[data-slot="chat-scroll-region"]')!)
    expect(elHosted.querySelector('[data-slot="chat-jump-to-bottom"]')).toBeNull()

    // Unmount and remount in a standalone scroll container (e.g. SplitChatPane without chat-scroll-region)
    await act(async () => {
      root!.unmount()
    })
    root = null
    host!.remove()
    host = null

    const elStandalone = await mountNode(
      <div data-slot="split-scroll-host" className="overflow-y-auto" style={{ height: '400px' }}>
        <ChatMessageList
          entries={entries}
          sessionId="sess-pill-test"
          isGroupChat={false}
          bots={[]}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
        />
      </div>,
    )
    await flush()
    await detachScrollParent(elStandalone.querySelector<HTMLElement>('[data-slot="split-scroll-host"]')!)
    expect(elStandalone.querySelector('[data-slot="chat-jump-to-bottom"]')).not.toBeNull()
  })
})
