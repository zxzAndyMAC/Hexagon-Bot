// W3-UI-V3-REVIEW-FIX Mandatory Regression Tests (B1–B5b + Cleanup #1/#2).
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { EditorView } from '@codemirror/view'
import type {
  BackendUpdatePlan,
  CommandRequest,
  MessageAttachment,
  ProtocolError,
} from '@hexagon/protocol-ts'
import { useAppStore } from './store'
import { DemoTransport } from './transport/demoTransport'
import { ProtocolErrorException, type HexClient, type StreamHandlers } from './transport/client'
import { TooltipProvider } from './components/ui/tooltip'
import IdeEditorPane from './components/views/IdeEditorPane'
import { SidebarSessionsList } from './components/shell/SidebarSessionsList'
import { GroupChatHeaderControls } from './components/chat/GroupChatOverlays'
import { AttachmentCard } from './components/views/ChatView'
import { customAvatarKeyForBot, customAvatarKeyForGroup } from './lib/customAvatars'
import { createTrackedObjectUrl, revokeAllTrackedObjectUrls } from './lib/objectUrlRegistry'
import '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

function makeHost(): { host: HTMLDivElement; root: Root } {
  const host = document.createElement('div')
  document.body.appendChild(host)
  return { host, root: createRoot(host) }
}

function wrapDemoClient(demo: DemoTransport, overrides: Partial<HexClient>): HexClient {
  return Object.assign(Object.create(Object.getPrototypeOf(demo)) as DemoTransport, demo, overrides)
}

async function waitForCm6View(host: HTMLElement): Promise<EditorView> {
  for (let i = 0; i < 40; i += 1) {
    const cm = host.querySelector<HTMLElement>('.cm-editor')
    const view = cm ? EditorView.findFromDOM(cm) : null
    if (view) return view
    await act(async () => {
      await new Promise((r) => setTimeout(r, 10))
    })
  }
  throw new Error('CM6 EditorView did not mount in time')
}

describe('W3-UI-V3-REVIEW-FIX Regression Suite (B1–B5b)', () => {
  let host: HTMLDivElement | null = null
  let root: Root | null = null

  beforeEach(async () => {
    const demo = new DemoTransport()
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
    useAppStore.setState({ toasts: [], customAvatars: {} })
  })

  afterEach(async () => {
    if (root) {
      await act(async () => root!.unmount())
      root = null
    }
    host?.remove()
    host = null
    revokeAllTrackedObjectUrls()
  })

  it('B1: blocks WriteWorkspaceFile for clean, truncated, and missing-SHA IDE files via Save button, Cmd+S, and store action', async () => {
    const demo = new DemoTransport()
    const writeCalls: CommandRequest[] = []
    await useAppStore.getState().setClient(
      wrapDemoClient(demo, {
        command: async (cmd) => {
          if (cmd.op === 'write_workspace_file') writeCalls.push(cmd)
          return demo.command(cmd)
        },
      }),
    )
    await useAppStore.getState().bootstrap()

    const demoSession = useAppStore.getState().sessions.find((s) => s.workspace.kind !== 'unbound')!
    const sessionId = demoSession.session_id
    const scopeId = demoSession.workspace.kind !== 'unbound' ? demoSession.workspace.scope_id : ''
    const filePath = 'src/truncated.ts'

    useAppStore.setState({
      activeSessionId: sessionId,
      ideOpenTabs: [filePath],
      ideActivePath: filePath,
      ideContentByPath: { [filePath]: 'const initial = 1;\n' },
      ideDraftsByPath: {},
      ideShaByPath: { [filePath]: 'a'.repeat(64) },
      ideTruncatedByPath: { [filePath]: false },
      ideConflictByPath: {},
    })

    const mounted = makeHost()
    host = mounted.host
    root = mounted.root

    await act(async () => {
      root!.render(
        <TooltipProvider>
          <IdeEditorPane />
        </TooltipProvider>,
      )
    })

    const saveBtn = () => host!.querySelector<HTMLButtonElement>('[data-ide-save-btn]')!
    const cmView = await waitForCm6View(host)

    // 1. Clean (non-dirty) file must NOT save via click or Cmd+S / Ctrl+S
    expect(saveBtn().getAttribute('aria-disabled')).toBe('true')
    await act(async () => {
      saveBtn().click()
      cmView.contentDOM.dispatchEvent(new KeyboardEvent('keydown', { key: 's', metaKey: true, bubbles: true }))
      cmView.contentDOM.dispatchEvent(new KeyboardEvent('keydown', { key: 's', ctrlKey: true, bubbles: true }))
    })
    expect(writeCalls).toHaveLength(0)

    // 2. Truncated file (>48 KiB) with dirty draft must remain blocked on UI + shortcut + store action
    await act(async () => {
      useAppStore.setState({
        ideTruncatedByPath: { [filePath]: true },
        ideDraftsByPath: { [filePath]: 'const edited = 2;\n' },
      })
    })
    expect(saveBtn().getAttribute('aria-disabled')).toBe('true')
    expect(cmView.state.readOnly).toBe(true)
    await act(async () => {
      saveBtn().click()
      cmView.contentDOM.dispatchEvent(new KeyboardEvent('keydown', { key: 's', metaKey: true, bubbles: true }))
    })
    const truncatedRes = await useAppStore.getState().saveWorkspaceFile(sessionId, scopeId, filePath)
    expect(truncatedRes).toBe('failed')
    expect(writeCalls).toHaveLength(0)

    // 3. Missing expected_sha256 with dirty draft must also fail closed on UI + shortcut + store action
    await act(async () => {
      useAppStore.setState({
        ideTruncatedByPath: { [filePath]: false },
        ideShaByPath: {},
        ideDraftsByPath: { [filePath]: 'const editedNoSha = 3;\n' },
      })
    })
    expect(saveBtn().getAttribute('aria-disabled')).toBe('true')
    await act(async () => {
      saveBtn().click()
      cmView.contentDOM.dispatchEvent(new KeyboardEvent('keydown', { key: 's', metaKey: true, bubbles: true }))
    })
    const missingShaRes = await useAppStore.getState().saveWorkspaceFile(sessionId, scopeId, filePath)
    expect(missingShaRes).toBe('failed')
    expect(writeCalls).toHaveLength(0)
  })

  it('B2a: consumes ideJumpTarget.nonce once so subsequent typing updates content without re-selecting the line', async () => {
    const demoSession = useAppStore.getState().sessions.find((s) => s.workspace.kind !== 'unbound')!
    const filePath = 'src/jump.ts'
    const initialText = 'line1\nline2 target\nline3'

    useAppStore.setState({
      activeSessionId: demoSession.session_id,
      ideOpenTabs: [filePath],
      ideActivePath: filePath,
      ideContentByPath: { [filePath]: initialText },
      ideDraftsByPath: {},
      ideShaByPath: { [filePath]: 'b'.repeat(64) },
      ideTruncatedByPath: { [filePath]: false },
      ideJumpTarget: { path: filePath, line: 2, nonce: 1001 },
    })

    const mounted = makeHost()
    host = mounted.host
    root = mounted.root

    await act(async () => {
      root!.render(
        <TooltipProvider>
          <IdeEditorPane />
        </TooltipProvider>,
      )
    })

    const cmView = await waitForCm6View(host)
    // Line 2 ("line2 target") starts at index 6 and ends at index 18
    expect(cmView.state.selection.main.from).toBe(6)
    expect(cmView.state.selection.main.to).toBe(18)

    // User places caret after line 2 and types characters; effect must NOT re-select line 2
    const nextText = 'line1\nline2 target!\nline3'
    await act(async () => {
      cmView.contentDOM.blur()
      cmView.dispatch({
        changes: { from: 0, to: cmView.state.doc.length, insert: nextText },
        selection: { anchor: 19, head: 19 },
      })
    })

    expect(cmView.state.doc.toString()).toBe(nextText)
    expect(useAppStore.getState().ideDraftsByPath[filePath]).toBe(nextText)
    expect(cmView.state.selection.main.from).toBe(19)
    expect(cmView.state.selection.main.to).toBe(19)
  })

  it('B3 + Cleanup #2: resolves prefixed bot:/group: custom avatar keys and closes GroupChatOverlays on Escape/outside pointerdown', async () => {
    const state = useAppStore.getState()
    const bot = state.bots[0]!
    const group = state.groups[0]!
    const baseSession = state.sessions[0]!
    const existingGroupSession = state.sessions.find(
      (s) => s.target.kind === 'group_chat' && s.target.group_id === group.group_id,
    )
    const groupSession =
      existingGroupSession ?? {
        ...baseSession,
        session_id: 'sess-group-avatar-test',
        title: group.display_name,
        target: { kind: 'group_chat' as const, group_id: group.group_id },
      }

    const botImg = 'data:image/png;base64,BOT_PREFIXED_OK'
    const groupImg = 'data:image/png;base64,GRP_PREFIXED_OK'
    const wrongBotImg = 'data:image/png;base64,WRONG_UNPREFIXED_BOT'
    const wrongGroupImg = 'data:image/png;base64,WRONG_UNPREFIXED_GRP'

    useAppStore.setState({
      sessions: existingGroupSession ? state.sessions : [...state.sessions, groupSession],
      customAvatars: {
        [customAvatarKeyForBot(bot.bot_id)]: { dataUrl: botImg },
        [customAvatarKeyForGroup(group.group_id)]: { dataUrl: groupImg },
        [bot.bot_id]: { dataUrl: wrongBotImg },
        [group.group_id]: { dataUrl: wrongGroupImg },
      },
    })

    const mounted = makeHost()
    host = mounted.host
    root = mounted.root

    await act(async () => {
      root!.render(
        <TooltipProvider>
          <div>
            <SidebarSessionsList />
            <GroupChatHeaderControls group={group} sessionId={groupSession.session_id} />
          </div>
        </TooltipProvider>,
      )
    })

    const sidebarImgs = Array.from(host.querySelectorAll('img')).map((img) => img.getAttribute('src'))
    expect(sidebarImgs).toContain(botImg)
    expect(sidebarImgs).toContain(groupImg)
    expect(sidebarImgs).not.toContain(wrongBotImg)
    expect(sidebarImgs).not.toContain(wrongGroupImg)

    // Open Group Members popover and verify prefixed bot avatar + Escape & outside pointerdown dismissal
    const membersBtn = host.querySelector<HTMLButtonElement>('[data-group-members-trigger]')!
    await act(async () => {
      membersBtn.click()
    })
    const popover = host.querySelector('[data-slot="group-members-popover"]')!
    expect(popover).not.toBeNull()
    const popoverImgs = Array.from(popover.querySelectorAll('img')).map((img) => img.getAttribute('src'))
    expect(popoverImgs).toContain(botImg)
    expect(popoverImgs).not.toContain(wrongBotImg)

    // Escape closes popover
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    expect(host.querySelector('[data-slot="group-members-popover"]')).toBeNull()

    // Reopen and outside pointerdown closes popover
    await act(async () => {
      membersBtn.click()
    })
    expect(host.querySelector('[data-slot="group-members-popover"]')).not.toBeNull()
    await act(async () => {
      document.body.dispatchEvent(new Event('pointerdown', { bubbles: true }))
    })
    expect(host.querySelector('[data-slot="group-members-popover"]')).toBeNull()
  })

  it('B4a: unsubscribes backend update stream on ev.done completion and on rejection (including user_cancelled)', async () => {
    const demo = new DemoTransport()
    const plan: BackendUpdatePlan = {
      plan_id: 'plan-sub-test',
      backend_id: 'claude-code',
      from_version: '1.0.0',
      target_version: '1.1.0',
      channel: 'stable',
      install_path_kind: 'npm',
      expected_pin: 'c'.repeat(64),
      display_command: 'npm i -g @anthropic-ai/claude-code@1.1.0',
      rollback_hint: 'npm i -g @anthropic-ai/claude-code@1.0.0',
      runnable: true,
      expires_at_ms: Date.now() + 60_000,
    }

    // Case 1: async stream completes with ev.done -> unsubscribe called exactly once when done arrives
    let capturedHandlers: StreamHandlers | null = null
    const unsub1 = vi.fn().mockResolvedValue(undefined)
    await useAppStore.getState().setClient(
      wrapDemoClient(demo, {
        subscribe: vi.fn().mockImplementation(async (_topic, handlers: StreamHandlers) => {
          capturedHandlers = handlers
          return {
            subscriptionId: 'sub-1',
            topic: _topic,
            getCurrentSubscriptionId: () => 'sub-1',
            getLastSeq: () => null,
            unsubscribe: unsub1,
          }
        }),
        confirmBackendUpdate: vi.fn().mockResolvedValue({
          op: 'backend_update_confirmed',
          plan_id: plan.plan_id,
          backend_id: plan.backend_id,
          started_at_ms: Date.now(),
        }),
      }),
    )

    const ok = await useAppStore.getState().confirmBackendUpdate(plan)
    expect(ok).toBe(true)
    expect(unsub1).not.toHaveBeenCalled()

    capturedHandlers!.onEvent(
      {
        channel: 'backend_update_progress',
        event: {
          plan_id: plan.plan_id,
          backend_id: plan.backend_id,
          seq: 1,
          stage: 'completed',
          log_lines: ['Done'],
          done: true,
          error: null,
          timestamp_ms: Date.now(),
        },
      },
      1,
    )
    expect(unsub1).toHaveBeenCalledTimes(1)

    // Case 2: confirmBackendUpdate rejects with user_cancelled -> unsubscribe called immediately
    const unsub2 = vi.fn().mockResolvedValue(undefined)
    const cancelledErr: ProtocolError = {
      code: 'user_cancelled',
      message: 'User cancelled update',
      details: null,
      retryable: true,
      recovery_action: { kind: 'none' },
    }
    await useAppStore.getState().setClient(
      wrapDemoClient(demo, {
        subscribe: vi.fn().mockResolvedValue({
          subscriptionId: 'sub-2',
          topic: { kind: 'backend_update', plan_id: plan.plan_id },
          getCurrentSubscriptionId: () => 'sub-2',
          getLastSeq: () => null,
          unsubscribe: unsub2,
        }),
        confirmBackendUpdate: vi.fn().mockRejectedValue(new ProtocolErrorException(cancelledErr)),
      }),
    )
    useAppStore.setState({ toasts: [] })

    const cancelledOk = await useAppStore.getState().confirmBackendUpdate(plan)
    expect(cancelledOk).toBe(false)
    expect(unsub2).toHaveBeenCalledTimes(1)
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)
  })

  it('B4b: revokes attachment ObjectURLs ONLY on message_accepted and preserves blob URLs on send failure rollback', async () => {
    const createSpy = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:https://hexagon.local/preview-img-1')
    const revokeSpy = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {})

    try {
      const demo = new DemoTransport()
      let shouldFailSend = true
      await useAppStore.getState().setClient(
        wrapDemoClient(demo, {
          command: async (cmd) => {
            if (cmd.op === 'send_message' && shouldFailSend) {
              throw new ProtocolErrorException({
                code: 'internal',
                message: 'Transient daemon error',
                details: null,
                retryable: true,
                recovery_action: { kind: 'retry' },
              })
            }
            return demo.command(cmd)
          },
        }),
      )
      await useAppStore.getState().bootstrap()

      const sid = useAppStore.getState().activeSessionId!
      const blobUrl = createTrackedObjectUrl(new Blob(['png-bytes'], { type: 'image/png' }))
      useAppStore.getState().addRichAttachments(sid, [
        {
          id: 'att-img-1',
          kind: 'image',
          label: 'diagram.png',
          fileName: 'diagram.png',
          mimeType: 'image/png',
          sizeBytes: 1024,
          detail: '1 KB',
          content: '[image]',
          previewDataUrl: blobUrl,
        },
      ])

      // 1. Failed send -> rollback preserves attachment & MUST NOT revoke blob URL
      await useAppStore.getState().sendMessage(sid, 'First attempt')
      expect(revokeSpy).not.toHaveBeenCalled()
      expect(useAppStore.getState().richAttachmentsBySession[sid]).toHaveLength(1)
      expect(useAppStore.getState().richAttachmentsBySession[sid][0].previewDataUrl).toBe(blobUrl)

      // 2. Accepted send -> revokes blob URL cleanly
      shouldFailSend = false
      await useAppStore.getState().sendMessage(sid, 'Second attempt')
      expect(revokeSpy).toHaveBeenCalledTimes(1)
      expect(revokeSpy).toHaveBeenCalledWith(blobUrl)
      expect(useAppStore.getState().richAttachmentsBySession[sid]).toHaveLength(0)
    } finally {
      createSpy.mockRestore()
      revokeSpy.mockRestore()
    }
  })

  it('B5b: renders staged_asset neutrally in AttachmentCard and excludes staged_asset from outbound SendMessage', async () => {
    const stagedImage: MessageAttachment = {
      kind: 'staged_asset',
      attachment_id: 'sa-img-1',
      asset_kind: 'image',
      display_name: 'screenshot.png',
      mime_type: 'image/png',
      byte_len: 4096,
      width: 1200,
      height: 800,
      preview_hash: 'e'.repeat(64),
    }
    const stagedFolder: MessageAttachment = {
      kind: 'staged_asset',
      attachment_id: 'sa-dir-2',
      asset_kind: 'folder',
      display_name: 'packages',
      mime_type: 'inode/directory',
      byte_len: 102400,
      folder_file_count: 500,
      folder_truncated: true,
    }

    const mounted = makeHost()
    host = mounted.host
    root = mounted.root

    await act(async () => {
      root!.render(
        <TooltipProvider>
          <div>
            <AttachmentCard attachment={stagedImage} />
            <AttachmentCard attachment={stagedFolder} />
          </div>
        </TooltipProvider>,
      )
    })

    const imgCard = host.querySelector('[data-slot="staged-asset-card"][data-attachment-id="sa-img-1"]')!
    expect(imgCard).not.toBeNull()
    expect(imgCard.getAttribute('data-asset-kind')).toBe('image')
    expect(imgCard.textContent).toContain('screenshot.png')
    expect(imgCard.textContent).toContain('1200×800')

    const dirCard = host.querySelector('[data-slot="staged-asset-card"][data-attachment-id="sa-dir-2"]')!
    expect(dirCard).not.toBeNull()
    expect(dirCard.getAttribute('data-asset-kind')).toBe('folder')
    expect(dirCard.textContent).toContain('packages/')
    expect(dirCard.textContent).toContain('500+')

    // Outbound SendMessage MUST NEVER carry staged_asset
    const demo = new DemoTransport()
    const sentCommands: CommandRequest[] = []
    await useAppStore.getState().setClient(
      wrapDemoClient(demo, {
        command: async (cmd) => {
          sentCommands.push(cmd)
          return demo.command(cmd)
        },
      }),
    )
    await useAppStore.getState().bootstrap()

    const sid = useAppStore.getState().activeSessionId!
    const fileRef: MessageAttachment = {
      kind: 'file_ref',
      display_path: 'src/index.ts',
      mime_type: 'text/typescript',
      byte_len: 512,
    }
    useAppStore.setState({
      attachmentsBySession: {
        ...useAppStore.getState().attachmentsBySession,
        [sid]: [fileRef, stagedImage, stagedFolder],
      },
    })

    await useAppStore.getState().sendMessage(sid, 'Send with mixed attachments')
    const sendCmd = sentCommands.find((c) => c.op === 'send_message')
    expect(sendCmd).toBeDefined()
    if (sendCmd && sendCmd.op === 'send_message') {
      expect(sendCmd.attachments).toEqual([fileRef])
      expect(sendCmd.attachments.some((a) => a.kind === 'staged_asset')).toBe(false)
    }
  })
})
