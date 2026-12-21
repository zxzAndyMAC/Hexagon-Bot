// Wave 3.4B Tests: Transport W34B Bridge, Dual-Track Native Voice STT (5 states + VoiceInputTab),
// and Unified Active Runs Projection across the 3 existing UI surfaces (zero 4th panel, zero idle polling).
import { act, createRef, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ActiveRunEntry, Group, SessionId } from '@hexagon/protocol-ts'
import i18n from './i18n'
import { useAppStore } from './store'
import { DemoTransport } from './transport/demoTransport'
import { TauriTransport, type TauriBridge } from './transport/tauriTransport'
import { TooltipProvider } from './components/ui/tooltip'
import { ChatComposer } from './components/chat/ChatComposer'
import { VoiceInputTab } from './components/settings/VoiceInputTab'
import { SidebarSessionsList } from './components/shell/SidebarSessionsList'
import { GroupTasksDrawer } from './components/chat/GroupTasksDrawer'
import { SidebarFooterDock } from './components/shell/SidebarFooterDock'
import { CLOUD_STT_ENGINES, parseVoiceHotwordsInput, trackForSttEngine } from './stores/voiceSlice'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let container: HTMLDivElement | null = null
let root: Root | null = null
let demo: DemoTransport

async function renderNode(node: ReactNode) {
  await act(async () => {
    root!.render(<TooltipProvider>{node}</TooltipProvider>)
  })
}

async function flush() {
  await act(async () => {
    await Promise.resolve()
    await Promise.resolve()
  })
}

beforeEach(async () => {
  await i18n.changeLanguage('en')
  demo = new DemoTransport()
  demo.w34b.downloadStepDelayMs = 15
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
})

afterEach(async () => {
  if (root) {
    await act(async () => {
      root!.unmount()
    })
    root = null
  }
  if (container) {
    container.remove()
    container = null
  }
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
})

describe('W34B Transport: TauriDesktopBridge exact invoke & event contracts', () => {
  it('invokes hex_voice_*, hex_export_artifact, hex_open_external_https({ href }), and cleans up hex://voice-level on dispose', async () => {
    const invokeCalls: { cmd: string; args: Record<string, unknown> | undefined }[] = []
    const listeners = new Map<string, ((ev: { payload: unknown }) => void)[]>()
    let unlistenCount = 0

    const bridge: TauriBridge = {
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>): Promise<T> => {
        invokeCalls.push({ cmd, args })
        if (cmd === 'hex_voice_start_capture') {
          return { started: true, sample_rate_hz: 16000, max_duration_ms: 300000 } as T
        }
        if (cmd === 'hex_voice_stop_and_transcribe') {
          return {
            raw_text: 'raw hello',
            polished_text: 'Polished hello.',
            used_polish: true,
            fallback_reason: null,
            engine_id: 'sense_voice_small_local',
            duration_ms: 1200,
            latency_ms: 140,
          } as T
        }
        if (cmd === 'hex_export_artifact') {
          return { saved: true, byte_len: 42 } as T
        }
        return undefined as T
      },
      listen: async <T,>(event: string, handler: (ev: { payload: T }) => void) => {
        const list = listeners.get(event) ?? []
        list.push(handler as (ev: { payload: unknown }) => void)
        listeners.set(event, list)
        return () => {
          unlistenCount += 1
        }
      },
    }

    const transport = new TauriTransport(bridge)
    const levels: { rms: number; elapsed_ms: number }[] = []
    await transport.subscribeVoiceLevel((ev) => levels.push(ev))

    // Valid event delivered; malformed event ignored
    for (const fn of listeners.get('hex://voice-level') ?? []) {
      fn({ payload: { rms: 92, elapsed_ms: 500 } })
      fn({ payload: { rms: 'bad' } })
    }
    expect(levels).toEqual([{ rms: 92, elapsed_ms: 500 }])

    const started = await transport.startVoiceCapture()
    expect(started).toEqual({ started: true, sample_rate_hz: 16000, max_duration_ms: 300000 })

    const res = await transport.stopAndTranscribeVoice({
      sessionId: 'sess-1',
      workspaceScopeId: 'ws-1',
      engineId: 'sense_voice_small_local',
      languageHint: 'zh-CN',
      aiPolish: true,
    })
    expect(res.polished_text).toBe('Polished hello.')

    await transport.cancelVoiceCapture()
    const exp = await transport.exportArtifact({
      kind: 'html',
      filenameSuggested: 'report.html',
      content: '<h1>Hi</h1>',
      encoding: 'utf8',
    })
    expect(exp).toEqual({ saved: true, byte_len: 42 })

    await transport.openExternalHttps('https://example.com/docs')

    expect(invokeCalls).toEqual([
      { cmd: 'hex_voice_start_capture', args: {} },
      {
        cmd: 'hex_voice_stop_and_transcribe',
        args: {
          sessionId: 'sess-1',
          workspaceScopeId: 'ws-1',
          engineId: 'sense_voice_small_local',
          languageHint: 'zh-CN',
          aiPolish: true,
        },
      },
      { cmd: 'hex_voice_cancel_capture', args: {} },
      {
        cmd: 'hex_export_artifact',
        args: {
          kind: 'html',
          filenameSuggested: 'report.html',
          content: '<h1>Hi</h1>',
          encoding: 'utf8',
        },
      },
      { cmd: 'hex_open_external_https', args: { href: 'https://example.com/docs' } },
    ])

    await transport.dispose()
    expect(unlistenCount).toBe(1)
  })
})

describe('W34B Module 1: Dual-Track Voice STT (5-state Composer loop + VoiceInputTab)', () => {
  function renderComposer(sessionId: SessionId, onSend = vi.fn().mockResolvedValue(undefined)) {
    const textareaRef = createRef<HTMLTextAreaElement>()
    return {
      textareaRef,
      onSend,
      node: (
        <ChatComposer
          sessionId={sessionId}
          mac={true}
          isTauriMode={false}
          liveTurnActive={false}
          workspace={{ kind: 'unbound' }}
          observedWorkspacePaths={[]}
          activeGroup={null}
          activeGroupMembers={[]}
          activeBackend={null}
          activeModel="claude-sonnet-4-5"
          backendPopoverOpen={false}
          onBackendPopoverOpenChange={() => {}}
          onPopoverCloseAutoFocus={() => {}}
          textareaRef={textareaRef}
          onOpenFilePicker={() => {}}
          onSend={onSend}
          onBackendSelect={() => {}}
          onIngestCandidates={async () => {}}
        />
      ),
    }
  }

  it('walks through all 5 Composer voice states: unconfigured -> TCC cancel silent -> recording -> cursor insert -> reversible polish & Cmd+Z', async () => {
    const sid = useAppStore.getState().sessions[0].session_id
    const { node, onSend, textareaRef } = renderComposer(sid)
    await renderNode(node)

    // State 1: Unconfigured popover
    const micBtn = container!.querySelector<HTMLButtonElement>('[data-voice-mic-btn]')!
    await act(async () => {
      micBtn.click()
    })
    const unconfPop = document.body.querySelector('[data-slot="voice-unconfigured-popover"]')
    expect(unconfPop).not.toBeNull()

    // Esc closes unconfigured popover
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    expect(document.body.querySelector('[data-slot="voice-unconfigured-popover"]')).toBeNull()

    // Configure local engine and verify mic tooltip uses human display name (never raw snake_case enum)
    await act(async () => {
      await useAppStore.getState().updateVoiceSettings({
        enabled_track: 'local',
        active_engine: 'sense_voice_small_local',
        ai_polish_enabled: true,
      })
    })
    expect(micBtn.getAttribute('title')).not.toContain('sense_voice_small_local')
    expect(micBtn.getAttribute('title')).toContain('SenseVoice')

    // State 2: TCC Microphone permission needed (default in Demo is not_determined)
    await act(async () => {
      micBtn.click()
    })
    expect(container!.querySelector('[data-slot="voice-permission-card"]')).not.toBeNull()
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)

    // Simulate user cancelling TCC request (denied) -> silent reset, zero red errors
    const reqPermSpy = vi
      .spyOn(demo, 'requestSystemPermission')
      .mockResolvedValueOnce({ kind: 'microphone', purpose: 'voice', status: 'denied' })
    const reqBtn = container!.querySelector<HTMLButtonElement>('[data-voice-request-permission-btn]')!
    await act(async () => {
      reqBtn.click()
    })
    expect(useAppStore.getState().voiceCapturePhase).toBe('idle')
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)
    reqPermSpy.mockRestore()

    // Grant microphone permission and enter State 3 (Recording) without overwriting draft
    await act(async () => {
      useAppStore.getState().setSessionDraft(sid, 'Prefix  suffix')
      await useAppStore.getState().requestSystemPermission('microphone')
    })
    textareaRef.current!.setSelectionRange(7, 7)

    await act(async () => {
      micBtn.click()
    })
    const recBar = container!.querySelector('[data-slot="composer-voice-bar"][data-voice-phase="recording"]')
    expect(recBar).not.toBeNull()
    expect(container!.querySelectorAll('.hx-voice-bar')).toHaveLength(10)
    expect(useAppStore.getState().draftsBySession[sid]).toBe('Prefix  suffix')

    // State 4 -> 5: Finish recording inserts at cursor without clobbering draft and without auto-sending
    const finishBtn = container!.querySelector<HTMLButtonElement>('[data-voice-finish-btn]')!
    await act(async () => {
      finishBtn.click()
    })
    expect(onSend).not.toHaveBeenCalled()
    expect(useAppStore.getState().draftsBySession[sid]).toBe(
      'Prefix Refactor voiceSlice and verify ActiveRuns projection. suffix',
    )

    // Reversible polish capsule appears & toggles to raw / back to polished
    const capsule = container!.querySelector('[data-slot="voice-polish-capsule"]')
    expect(capsule).not.toBeNull()
    const toggleBtn = container!.querySelector<HTMLButtonElement>('[data-voice-polish-toggle]')!
    await act(async () => {
      toggleBtn.click()
    })
    expect(useAppStore.getState().draftsBySession[sid]).toBe(
      'Prefix refactor voice slice and check active runs suffix',
    )
    await act(async () => {
      toggleBtn.click()
    })
    expect(useAppStore.getState().draftsBySession[sid]).toBe(
      'Prefix Refactor voiceSlice and verify ActiveRuns projection. suffix',
    )

    // Cmd+Z reverts polished text back to raw transcript
    await act(async () => {
      textareaRef.current!.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'z', metaKey: true, bubbles: true, cancelable: true }),
      )
    })
    expect(useAppStore.getState().draftsBySession[sid]).toBe(
      'Prefix refactor voice slice and check active runs suffix',
    )

    // Fallback when AI polish fails/times out: inserts raw_text seamlessly with no polish capsule
    demo.w34b.demoTranscriptOverride = {
      raw_text: 'raw fallback text',
      polished_text: null,
      used_polish: false,
      fallback_reason: 'utility_timeout',
    }
    await act(async () => {
      useAppStore.getState().setSessionDraft(sid, '')
      await useAppStore.getState().beginVoiceCapture(sid)
      await useAppStore.getState().finishVoiceCapture(sid, { start: 0, end: 0 })
    })
    expect(useAppStore.getState().draftsBySession[sid]).toBe('raw fallback text')
    expect(useAppStore.getState().voiceReversiblePolish).toBeNull()
  })

  it('VoiceInputTab enforces dual-track isolation, Scale-to-Zero notice, available_on_host gating, cloud key redirect, and <=50 deduped hotwords', async () => {
    const subSpy = vi.spyOn(demo, 'subscribe')
    await renderNode(<VoiceInputTab />)
    await flush()

    // Zero native select elements
    expect(container!.querySelectorAll('select')).toHaveLength(0)
    // Scale-to-Zero honest banner
    expect(container!.querySelector('[data-slot="voice-scale-to-zero-banner"]')).not.toBeNull()
    // Idle 0 stt_model_download subscriptions when nothing is downloading
    expect(subSpy.mock.calls.filter(([topic]) => topic.kind === 'stt_model_download')).toHaveLength(0)

    // Apple SpeechAnalyzer shown when available_on_host === true, hidden when false
    expect(container!.querySelector('[data-voice-engine-select="apple_speech_analyzer"]')).not.toBeNull()
    await act(async () => {
      demo.w34b.setModelStatus({
        engine_id: 'apple_speech_analyzer',
        display_name: 'Apple SpeechAnalyzer',
        approx_bytes: 0,
        phase: { kind: 'not_installed' },
        worker_warm: false,
        idle_unload_in_secs: null,
        available_on_host: false,
      })
      await useAppStore.getState().refreshSttModels()
    })
    expect(container!.querySelector('[data-voice-engine-select="apple_speech_analyzer"]')).toBeNull()

    // Download -> ready -> delete lifecycle
    const dlBtn = container!.querySelector<HTMLButtonElement>('[data-voice-download-model="sense_voice_small_local"]')!
    await act(async () => {
      dlBtn.click()
      await new Promise((r) => setTimeout(r, 90))
    })
    expect(container!.querySelector('[data-voice-model-ready="sense_voice_small_local"]')).not.toBeNull()

    const delBtn = container!.querySelector<HTMLButtonElement>('[data-voice-delete-model="sense_voice_small_local"]')!
    await act(async () => {
      delBtn.click()
    })
    expect(container!.querySelector('[data-voice-download-model="sense_voice_small_local"]')).not.toBeNull()

    // Switch to Cloud track: shows official provider cards, zero duplicate API key password input, jump to providers
    const cloudCard = container!.querySelector<HTMLButtonElement>('[data-voice-track-card="cloud"]')!
    await act(async () => {
      cloudCard.click()
    })
    expect(container!.querySelector('[data-slot="voice-cloud-track"]')).not.toBeNull()
    expect(container!.querySelectorAll('input[type="password"]')).toHaveLength(0)
    const gotoProviders = container!.querySelector<HTMLButtonElement>('[data-voice-goto-providers]')
    expect(gotoProviders).not.toBeNull()
    await act(async () => {
      gotoProviders!.click()
    })
    expect(useAppStore.getState().settingsActiveTab).toBe('providers')

    // Hotwords deduplication & 50-word hard cap
    const raw60 = Array.from({ length: 60 }, (_, i) => (i < 5 ? 'Hexagon' : `term_${i}`)).join(', ')
    const parsed = parseVoiceHotwordsInput(raw60)
    expect(parsed).toHaveLength(50)
    expect(parsed.filter((w) => w === 'Hexagon')).toHaveLength(1)
  })

  it('pairs doubao_asr exhaustively across cloud helpers, bridge validation, settings tab, and mic tooltip', async () => {
    expect(CLOUD_STT_ENGINES.has('doubao_asr')).toBe(true)
    expect(trackForSttEngine('doubao_asr')).toBe('cloud')

    const bridge: TauriBridge = {
      invoke: async <T,>(cmd: string): Promise<T> => {
        if (cmd === 'hex_voice_stop_and_transcribe') {
          return {
            raw_text: 'doubao ok',
            polished_text: null,
            used_polish: false,
            fallback_reason: null,
            engine_id: 'doubao_asr',
            duration_ms: 900,
            latency_ms: 110,
          } as T
        }
        return undefined as T
      },
      listen: async () => () => {},
    }
    const transport = new TauriTransport(bridge)
    const tx = await transport.stopAndTranscribeVoice({
      sessionId: 'sess-doubao',
      engineId: 'doubao_asr',
      aiPolish: false,
    })
    expect(tx.engine_id).toBe('doubao_asr')
    await transport.dispose()

    await renderNode(<VoiceInputTab />)
    await flush()
    const cloudCard = container!.querySelector<HTMLButtonElement>('[data-voice-track-card="cloud"]')!
    await act(async () => {
      cloudCard.click()
    })
    const doubaoBtn = container!.querySelector<HTMLButtonElement>('[data-voice-engine-select="doubao_asr"]')
    expect(doubaoBtn).not.toBeNull()
    await act(async () => {
      doubaoBtn!.click()
    })
    expect(useAppStore.getState().appSettings.voice?.active_engine).toBe('doubao_asr')

    const sid = useAppStore.getState().sessions[0].session_id
    const { node } = renderComposer(sid)
    await renderNode(node)
    const micBtn = container!.querySelector<HTMLButtonElement>('[data-voice-mic-btn]')!
    expect(micBtn.getAttribute('title')).not.toContain('doubao_asr')
    expect(micBtn.getAttribute('title')).toContain('Doubao ASR')
  })
})

describe('W34B Module 2: Unified Active Runs Projection across 3 existing surfaces (zero 4th panel)', () => {
  it('feeds SidebarSessionsList, GroupTasksDrawer, and SidebarFooterDock from the single activeRunsSlice with jump & stop actions', async () => {
    const state = useAppStore.getState()
    const sess = state.sessions[0]
    const group: Group = state.groups[0]
    const bot = state.bots[0]
    const now = Date.now()

    // Seed an active group task
    await act(async () => {
      await useAppStore.getState().createGroupTask({
        groupId: group.group_id,
        sessionId: sess.session_id,
        title: 'Audit CSP sandbox',
        doneMeans: 'Zero violations',
        status: 'in_progress',
        ownerBotId: bot.bot_id,
      })
    })
    const taskId = useAppStore.getState().groupTaskIdsByGroup[group.group_id]?.[0]
    expect(taskId).toBeTruthy()

    const runs: ActiveRunEntry[] = [
      {
        session_id: sess.session_id,
        turn_id: 'turn-live-1',
        bot_id: bot.bot_id,
        group_id: group.group_id,
        group_task_id: taskId,
        session_title: sess.title,
        current_tool_name: 'Bash',
        phase: 'tool_executing',
        started_at_ms: now - 15_000,
        updated_at_ms: now,
      },
    ]

    await act(async () => {
      demo.w34b.setActiveRuns(runs)
      await Promise.resolve()
    })
    expect(useAppStore.getState().activeRuns).toHaveLength(1)

    const cancelSpy = vi.spyOn(useAppStore.getState(), 'cancelActiveTurn').mockResolvedValue(true)

    await renderNode(
      <div>
        <SidebarSessionsList />
        <GroupTasksDrawer
          open={true}
          group={group}
          sessionId={sess.session_id}
          memberBots={state.bots}
          onClose={() => {}}
        />
        <SidebarFooterDock collapsed={false} />
      </div>,
    )
    await flush()

    // Surface 1: SidebarSessionsList active run sub-row + 2-step stop confirm
    const sideRow = container!.querySelector(`[data-sidebar-active-run="${sess.session_id}"]`)
    expect(sideRow?.textContent).toContain('Bash')
    const stopBtn = container!.querySelector<HTMLButtonElement>(`[data-sidebar-stop-run-btn="${sess.session_id}"]`)!
    await act(async () => {
      stopBtn.click()
    })
    expect(cancelSpy).not.toHaveBeenCalled()
    expect(stopBtn.dataset.confirming).toBe('true')
    await act(async () => {
      stopBtn.click()
    })
    expect(cancelSpy).toHaveBeenCalledWith(sess.session_id)

    // Surface 2: GroupTasksDrawer shows live tool + Locate/Stop buttons
    const liveProj = container!.querySelector(`[data-task-live-projection="${taskId}"]`)
    expect(liveProj?.textContent).toContain('Bash')
    expect(container!.querySelector(`[data-task-jump-run="${taskId}"]`)).not.toBeNull()
    expect(container!.querySelector(`[data-task-stop-run="${taskId}"]`)).not.toBeNull()

    // Surface 3: SidebarFooterDock Keep Awake pulse dot + popover active runs + summary
    expect(container!.querySelector('[data-keep-awake-active-pulse]')).not.toBeNull()
    const awakeBtn = container!.querySelector<HTMLButtonElement>('[data-keep-awake-btn]')!
    await act(async () => {
      awakeBtn.click()
    })
    const pop = document.body.querySelector('[data-slot="keep-awake-popover"]')
    expect(pop).not.toBeNull()
    expect(pop!.querySelector(`[data-keep-awake-run-row="${sess.session_id}"]`)).not.toBeNull()
    expect(pop!.querySelector('[data-keep-awake-summary]')?.textContent).toContain('1')

    cancelSpy.mockRestore()
  })

  it('B2: ComposerVoiceBar does not hijack Enter on focused buttons or Escape/Enter when a modal dialog is open', async () => {
    const sessId = useAppStore.getState().sessions[0].session_id
    await act(async () => {
      await useAppStore.getState().selectSession(sessId)
      await useAppStore.getState().updateVoiceSettings({
        enabled_track: 'local',
        active_engine: 'sense_voice_small_local',
      })
      await useAppStore.getState().requestSystemPermission('microphone')
    })

    const stopSpy = vi.spyOn(demo, 'stopAndTranscribeVoice')
    const cancelSpy = vi.spyOn(demo, 'cancelVoiceCapture')

    const taRef = createRef<HTMLTextAreaElement>()
    await renderNode(
      <ChatComposer
        sessionId={sessId}
        mac={true}
        isTauriMode={false}
        liveTurnActive={false}
        workspace={{ kind: 'unbound' }}
        observedWorkspacePaths={[]}
        activeGroup={null}
        activeGroupMembers={[]}
        activeBackend={null}
        activeModel="claude-sonnet-4-5"
        backendPopoverOpen={false}
        onBackendPopoverOpenChange={() => {}}
        onPopoverCloseAutoFocus={() => {}}
        textareaRef={taRef}
        onOpenFilePicker={() => {}}
        onSend={async () => {}}
        onBackendSelect={() => {}}
        onIngestCandidates={async () => {}}
      />,
    )
    await act(async () => {
      await useAppStore.getState().beginVoiceCapture(sessId)
    })
    await flush()
    expect(useAppStore.getState().voiceCapturePhase).toBe('recording')

    // 1. Focus [data-voice-cancel-btn] and press Enter -> must NOT trigger stopAndTranscribeVoice
    const cancelBtn = container!.querySelector<HTMLButtonElement>('[data-voice-cancel-btn]')!
    expect(cancelBtn).not.toBeNull()
    cancelBtn.focus()
    await act(async () => {
      cancelBtn.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
    })
    expect(stopSpy).not.toHaveBeenCalled()
    expect(useAppStore.getState().voiceCapturePhase).toBe('recording')

    // 2. When a [role="dialog"] is open, Escape and Enter must NOT trigger cancel or stop
    const modal = document.createElement('div')
    modal.setAttribute('role', 'dialog')
    document.body.appendChild(modal)
    try {
      await act(async () => {
        window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
        window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
      })
      expect(cancelSpy).not.toHaveBeenCalled()
      expect(stopSpy).not.toHaveBeenCalled()
      expect(useAppStore.getState().voiceCapturePhase).toBe('recording')
    } finally {
      modal.remove()
    }

    stopSpy.mockRestore()
    cancelSpy.mockRestore()
  })

  it('B3: beginVoiceCapture deduplicates concurrent double-clicks and requestVoiceMicPermission aborts on session switch', async () => {
    const sessions = useAppStore.getState().sessions
    const sessA = sessions[0].session_id
    const sessB = sessions[1]?.session_id ?? ('sess-b-race' as SessionId)

    await act(async () => {
      await useAppStore.getState().selectSession(sessA)
      await useAppStore.getState().updateVoiceSettings({
        enabled_track: 'local',
        active_engine: 'sense_voice_small_local',
      })
    })

    // 1. Double-click race: first beginVoiceCapture is awaiting startVoiceCapture
    let resolveStart!: () => void
    const startGate = new Promise<void>((resolve) => {
      resolveStart = resolve
    })
    const startSpy = vi.spyOn(demo, 'startVoiceCapture').mockImplementation(async () => {
      await startGate
      return { started: true, sample_rate_hz: 16_000, max_duration_ms: 120_000 }
    })
    const cancelSpy = vi.spyOn(demo, 'cancelVoiceCapture')

    let p1!: Promise<boolean>
    let p2!: Promise<boolean>
    await act(async () => {
      p1 = useAppStore.getState().beginVoiceCapture(sessA)
      p2 = useAppStore.getState().beginVoiceCapture(sessA)
      resolveStart()
      await Promise.all([p1, p2])
    })

    expect(await p1).toBe(true)
    expect(await p2).toBe(false)
    expect(startSpy).toHaveBeenCalledTimes(1)
    expect(cancelSpy).toHaveBeenCalledTimes(0)
    expect(useAppStore.getState().voiceCapturePhase).toBe('recording')

    await act(async () => {
      await useAppStore.getState().cancelVoiceCapture()
    })
    startSpy.mockClear()
    cancelSpy.mockClear()

    // 2. Cross-session race during TCC microphone permission request
    let resolvePerm!: (row: { kind: 'microphone'; purpose: string; status: 'granted' }) => void
    const permGate = new Promise<{ kind: 'microphone'; purpose: string; status: 'granted' }>((resolve) => {
      resolvePerm = resolve
    })
    const reqPermSpy = vi
      .spyOn(useAppStore.getState(), 'requestSystemPermission')
      .mockImplementation((() => permGate) as typeof demo.query extends never ? never : () => Promise<never>)

    let permPromise!: Promise<boolean>
    await act(async () => {
      permPromise = useAppStore.getState().requestVoiceMicPermission(sessA)
      // Switch to sessB while TCC dialog is still pending
      useAppStore.setState({ activeSessionId: sessB })
      useAppStore.getState().onVoiceSessionChange(sessB)
      resolvePerm({ kind: 'microphone', purpose: 'voice', status: 'granted' })
      await permPromise
    })

    expect(await permPromise).toBe(false)
    expect(startSpy).not.toHaveBeenCalled()
    expect(useAppStore.getState().voiceCapturePhase).toBe('idle')

    reqPermSpy.mockRestore()
    startSpy.mockRestore()
    cancelSpy.mockRestore()
  })

  it('N2: enforces monotonic snapshot_at_ms freshness and omits duplicate list_active_runs from refreshW3Core', async () => {
    const sess = useAppStore.getState().sessions[0]
    const baseTs = (useAppStore.getState().activeRunsSnapshotAtMs ?? Date.now()) + 10_000
    const newerRun: ActiveRunEntry = {
      session_id: sess.session_id,
      turn_id: 'turn-fresh',
      bot_id: useAppStore.getState().bots[0].bot_id,
      group_id: null,
      group_task_id: null,
      session_title: sess.title,
      current_tool_name: 'Read',
      phase: 'tool_executing',
      started_at_ms: baseTs - 500,
      updated_at_ms: baseTs,
    }

    // Newer stream snapshot arrives at baseTs
    await act(async () => {
      useAppStore.getState().applyActiveRunsChanged([newerRun], baseTs)
    })
    expect(useAppStore.getState().activeRuns).toHaveLength(1)
    expect(useAppStore.getState().activeRunsSnapshotAtMs).toBe(baseTs)

    // Slower list_active_runs response with older snapshot_at_ms must NOT overwrite newer snapshot
    const origQuery = demo.query.bind(demo)
    const querySpy = vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'list_active_runs') {
        return { op: 'active_run_list', runs: [], snapshot_at_ms: baseTs - 1_000 }
      }
      return origQuery(req)
    })

    await act(async () => {
      await useAppStore.getState().refreshActiveRuns()
    })
    expect(useAppStore.getState().activeRuns).toHaveLength(1)
    expect(useAppStore.getState().activeRunsSnapshotAtMs).toBe(baseTs)

    // Older stream event must also be ignored
    await act(async () => {
      useAppStore.getState().applyActiveRunsChanged([], baseTs - 500)
    })
    expect(useAppStore.getState().activeRuns).toHaveLength(1)

    // refreshW3Core must NOT issue a duplicate list_active_runs query
    querySpy.mockClear()
    await act(async () => {
      await useAppStore.getState().refreshW3Core()
    })
    expect(querySpy.mock.calls.some(([req]) => req.op === 'list_active_runs')).toBe(false)

    querySpy.mockRestore()
  })
})
