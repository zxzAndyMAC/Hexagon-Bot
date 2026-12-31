// D81-UI-POLISH Regression Suite (Demo v3.7.17 · A24/A25, A07, E04, H02, INV-D81-08, 7-Locale Parity, CJK & D59 Guards).
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  CommandRequest,
  CommandResponse,
  FallbackChain,
  QueryRequest,
  QueryResponse,
  ServiceView,
  SpeechConfigView,
  SpeechCredentialProvider,
} from '@hexagon/protocol-ts'
import { TooltipProvider } from '@/components/ui/tooltip'
import { ConnectionStatusBanner } from '@/components/shell/ConnectionStatusBanner'
import { ModelProvidersTab } from '@/components/settings/ModelProvidersTab'
import { VoiceInputTab } from '@/components/settings/VoiceInputTab'
import { SpeechOutputSection } from '@/components/settings/SpeechOutputSection'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport/demoTransport'
import { TauriTransport, type TauriBridge } from '@/transport/tauriTransport'
import { ProtocolErrorException, type HexClient } from '@/transport/client'
import i18n from '@/i18n'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let container: HTMLDivElement | null = null
let root: Root | null = null
let demo: DemoTransport

async function mountNode(node: ReactNode): Promise<HTMLDivElement> {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  container?.remove()
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
  await act(async () => {
    root!.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return container
}

function wrapClient(
  base: DemoTransport,
  overrides: {
    query?: HexClient['query']
    command?: HexClient['command']
  },
): HexClient {
  return new Proxy(base, {
    get(target, prop, receiver) {
      if (prop === 'query' && overrides.query) return overrides.query
      if (prop === 'command' && overrides.command) return overrides.command
      const value = Reflect.get(target, prop, receiver)
      return typeof value === 'function' ? value.bind(target) : value
    },
  }) as unknown as HexClient
}

function makeService(overrides: Partial<ServiceView> = {}): ServiceView {
  return {
    id: 'svc-d81-1',
    rev: 1,
    preset_id: 'deepseek',
    brand_key: 'deepseek',
    name: 'DeepSeek Direct',
    protocol: 'open_ai_chat',
    endpoint_display: 'https://api.deepseek.com/v1',
    enabled: true,
    key_state: { kind: 'stored', fingerprint_redacted: 'ref-aabbccddeeff' },
    test_state: { kind: 'untested' },
    model_count: 2,
    is_background_utility: false,
    ...overrides,
  }
}

function flattenLocale(obj: Record<string, unknown>, prefix = '', out = new Map<string, string>()): Map<string, string> {
  for (const [key, val] of Object.entries(obj)) {
    const full = prefix ? `${prefix}.${key}` : key
    if (val && typeof val === 'object' && !Array.isArray(val)) {
      flattenLocale(val as Record<string, unknown>, full, out)
    } else if (typeof val === 'string') {
      out.set(full, val)
    }
  }
  return out
}

function placeholdersOf(text: string): string[] {
  return [...text.matchAll(/\{\{\s*([\w.-]+)\s*\}\}/g)].map((m) => m[1]).sort()
}

describe('D81-UI-POLISH Regression Suite (Demo v3.7.17)', () => {
  beforeEach(async () => {
    vi.useRealTimers()
    localStorage.clear()
    await i18n.changeLanguage('en')
    demo = new DemoTransport({ streamDelayMs: 0 })
    demo.w35.stepDelayMs = 1
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
    useAppStore.setState({ toasts: [], connectionError: null, resumeBanner: null })
  })

  afterEach(async () => {
    vi.useRealTimers()
    vi.restoreAllMocks()
    if (root) {
      await act(async () => {
        root?.unmount()
      })
      root = null
    }
    container?.remove()
    container = null
    await useAppStore.getState().resetHiringTransient()
    demo.dispose()
  })

  // -------------------------------------------------------------------------
  // A24 / A25: extendHiringOffer refreshes fallbackChains via list_fallback_chains
  // -------------------------------------------------------------------------
  it('A24/A25: extendHiringOffer refreshes fallbackChains under client/epoch guard and survives query failures', async () => {
    const mintedChain: FallbackChain = {
      chain_id: 'chain-hired-v17',
      name: 'Hired Specialist Chain',
      shared: false,
      slots: [
        {
          backend_id: 'claude-code',
          model_id: 'claude-sonnet-4-5',
          effort: 'high',
          permission_profile: null,
          health: { kind: 'ready' },
        },
      ],
      updated_at_ms: 1765700123000,
    }

    let listChainsCalls = 0
    const wrapped = wrapClient(demo, {
      query: async (req: QueryRequest) => {
        if (req.op === 'list_fallback_chains') {
          listChainsCalls += 1
          return { op: 'fallback_chain_list', chains: [...useAppStore.getState().fallbackChains, mintedChain] }
        }
        return demo.query(req)
      },
    })
    await useAppStore.getState().setClient(wrapped)
    await useAppStore.getState().bootstrap()
    listChainsCalls = 0

    const session = await useAppStore.getState().startHiringSession({
      roleIntent: 'Release verification specialist',
      workspaceScopeId: null,
    })
    expect(session).not.toBeNull()

    const hired = await useAppStore.getState().extendHiringOffer({
      displayName: 'Release Verifier',
      fallbackChainId: mintedChain.chain_id,
    })
    expect(hired).not.toBeNull()
    expect(listChainsCalls).toBe(1)
    expect(useAppStore.getState().fallbackChains.some((c) => c.chain_id === mintedChain.chain_id)).toBe(true)

    // Guard test: stale list_fallback_chains response after resetHiringTransient (epoch change) is dropped
    let resolveDeferredChains!: (res: { op: 'fallback_chain_list'; chains: FallbackChain[] }) => void
    let markChainsQueryStarted!: () => void
    const chainsQueryStarted = new Promise<void>((resolve) => {
      markChainsQueryStarted = resolve
    })
    const staleChain: FallbackChain = { ...mintedChain, chain_id: 'chain-stale-should-ignore', name: 'Stale' }
    const wrappedDeferred = wrapClient(demo, {
      query: async (req: QueryRequest) => {
        if (req.op === 'list_fallback_chains') {
          markChainsQueryStarted()
          return new Promise((resolve) => {
            resolveDeferredChains = resolve
          })
        }
        return demo.query(req)
      },
    })
    await useAppStore.getState().setClient(wrappedDeferred)
    await useAppStore.getState().startHiringSession({
      roleIntent: 'Epoch guard check',
      workspaceScopeId: null,
    })
    const offerPromise = useAppStore.getState().extendHiringOffer({ displayName: 'Epoch Guard Bot' })
    await chainsQueryStarted
    await useAppStore.getState().resetHiringTransient()
    resolveDeferredChains({ op: 'fallback_chain_list', chains: [staleChain] })
    await offerPromise
    expect(useAppStore.getState().fallbackChains.some((c) => c.chain_id === staleChain.chain_id)).toBe(false)

    // Resilience test: list_fallback_chains failure NEVER breaks offer acceptance
    const wrappedErr = wrapClient(demo, {
      query: async (req: QueryRequest) => {
        if (req.op === 'list_fallback_chains') {
          throw new Error('temporary query failure')
        }
        return demo.query(req)
      },
    })
    await useAppStore.getState().setClient(wrappedErr)
    await useAppStore.getState().startHiringSession({
      roleIntent: 'Query error resilience check',
      workspaceScopeId: null,
    })
    const resilientBot = await useAppStore.getState().extendHiringOffer({ displayName: 'Resilient Bot' })
    expect(resilientBot).not.toBeNull()
    expect(useAppStore.getState().bots.some((b) => b.bot_id === resilientBot!.bot_id)).toBe(true)
  })

  // -------------------------------------------------------------------------
  // A07 / INV-D81-10: ConnectionStatusBanner cold-start vs genuine disconnect -> reconnect
  // -------------------------------------------------------------------------
  it('A07: ConnectionStatusBanner suppresses 5s restored banner on same-version cold restart while preserving genuine disconnect -> reconnect', async () => {
    vi.useFakeTimers()

    // Same-version cold restart: upgradeStatus is committed, resumeBanner is null, connectionError was never set
    await act(async () => {
      useAppStore.setState({
        connectionError: null,
        resumeBanner: null,
        upgradeStatus: {
          current_version: '3.7.17',
          phase: { kind: 'committed', active_version: '3.7.17', committed_at_ms: 1765700000000 },
          trial_timeout_ms: 30_000,
          snapshot_precheck: null,
          updated_at_ms: 1765700000000,
        },
      })
    })
    const el = await mountNode(<ConnectionStatusBanner />)
    expect(el.querySelector('[data-slot="connection-status-banner"]')).toBeNull()
    expect(el.querySelector('[data-slot="d21-restored-banner"]')).toBeNull()

    // Genuine disconnect -> shows reconnecting banner
    await act(async () => {
      useAppStore.setState({
        connectionError: {
          code: 'backend_unavailable',
          message: 'Daemon disconnected',
          retryable: true,
          recovery_action: { kind: 'retry' },
        },
      })
    })
    expect(el.querySelector('[data-slot="connection-status-banner"]')).not.toBeNull()
    expect(el.querySelector('[data-slot="d21-restored-banner"]')).toBeNull()

    // Genuine reconnect -> displays 5s restored sessions banner, then auto-fades
    await act(async () => {
      useAppStore.setState({ connectionError: null })
    })
    const restored = el.querySelector('[data-slot="d21-restored-banner"]')
    expect(restored).not.toBeNull()
    expect(restored!.textContent).toContain(
      i18n.t('shell.restoredSessionsNotice', { count: useAppStore.getState().sessions.length }),
    )

    await act(async () => {
      vi.advanceTimersByTime(5_050)
    })
    expect(el.querySelector('[data-slot="d21-restored-banner"]')).toBeNull()

    // Second disconnect -> reconnect can be dismissed manually
    await act(async () => {
      useAppStore.setState({
        connectionError: {
          code: 'backend_unavailable',
          message: 'Daemon disconnected again',
          retryable: true,
          recovery_action: { kind: 'retry' },
        },
      })
    })
    await act(async () => {
      useAppStore.setState({ connectionError: null })
    })
    expect(el.querySelector('[data-slot="d21-restored-banner"]')).not.toBeNull()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-d21-restored-dismiss]')!.click()
    })
    expect(el.querySelector('[data-slot="d21-restored-banner"]')).toBeNull()
  })

  // -------------------------------------------------------------------------
  // E04 / INV-D81-03: ModelProvidersTab Verified (no countdown) & Reachable (catalog-reachable)
  // -------------------------------------------------------------------------
  it('E04: ModelProvidersTab renders Verified without expiry countdown and Reachable with honest catalog-reachable copy', async () => {
    const seededServices: ServiceView[] = [
      makeService({
        id: 'svc-verified',
        name: 'Verified Service',
        test_state: {
          kind: 'verified',
          checked_at_ms: 1765700000000,
          verified_until_ms: 1765700300000,
          latency_ms: 142,
          model_id: 'deepseek-chat',
        },
      }),
      makeService({
        id: 'svc-reachable',
        name: 'Reachable Service',
        test_state: {
          kind: 'reachable',
          checked_at_ms: 1765700000000,
          latency_ms: 88,
          model_count: 5,
        },
      }),
    ]
    const wrapped = wrapClient(demo, {
      query: async (req: QueryRequest) => {
        if (req.op === 'list_services') return { op: 'service_list', services: seededServices }
        return demo.query(req)
      },
    })
    await useAppStore.getState().setClient(wrapped)
    useAppStore.setState({ services: seededServices })

    const elEn = await mountNode(<ModelProvidersTab />)
    const verifiedBadgeEn = elEn.querySelector('[data-service-card="svc-verified"] [data-service-status-badge]')!
    expect(verifiedBadgeEn.textContent).toContain('Inference verified · 142ms')
    expect(verifiedBadgeEn.textContent).not.toMatch(/until|\d{2}:\d{2}/i)

    const reachableBadgeEn = elEn.querySelector('[data-service-card="svc-reachable"] [data-service-status-badge]')!
    expect(reachableBadgeEn.textContent).toContain('Catalog reachable · 88ms · 5 models')
    expect(reachableBadgeEn.textContent).not.toContain('Ready')
    expect(reachableBadgeEn.textContent).not.toContain('Verified')

    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    const verifiedBadgeZh = elEn.querySelector('[data-service-card="svc-verified"] [data-service-status-badge]')!
    expect(verifiedBadgeZh.textContent).toContain('已验证推理 · 142ms')
    expect(verifiedBadgeZh.textContent).not.toContain('有效至')

    const reachableBadgeZh = elEn.querySelector('[data-service-card="svc-reachable"] [data-service-status-badge]')!
    expect(reachableBadgeZh.textContent).toContain('目录可达 · 88ms · 5 个模型')
    expect(reachableBadgeZh.textContent).not.toContain('就绪')
  })

  // -------------------------------------------------------------------------
  // H02 / INV-D81-07: deleteService never exposes bare "Conflict"
  // -------------------------------------------------------------------------
  it('H02: deleteService maps bare Conflict/Resource conflict to localized providers.deleteInUseError and cleans prefixed conflict reasons', async () => {
    const conflictCases = [
      { raw: 'Conflict', expected: i18n.t('providers.deleteInUseError') },
      { raw: 'Resource conflict', expected: i18n.t('providers.deleteInUseError') },
      { raw: '', expected: i18n.t('providers.deleteInUseError') },
      {
        raw: 'Conflict: Service is still referenced by fallback chain Primary',
        expected: i18n.t('providers.deleteConflictFallbackChain'),
      },
      {
        raw: 'Referenced by background utility route',
        expected: i18n.t('providers.deleteConflictBackgroundRoute'),
      },
    ]

    for (const tc of conflictCases) {
      useAppStore.setState({ toasts: [] })
      const wrapped = wrapClient(demo, {
        command: async (cmd: CommandRequest) => {
          if (cmd.op === 'delete_service') {
            throw new ProtocolErrorException({
              code: 'conflict',
              message: tc.raw,
              retryable: false,
              recovery_action: { kind: 'none' },
            })
          }
          return demo.command(cmd)
        },
      })
      await useAppStore.getState().setClient(wrapped)
      const ok = await useAppStore.getState().deleteService('svc-in-use', 1)
      expect(ok).toBe(false)
      const toast = useAppStore.getState().toasts.at(-1)
      expect(toast).toBeDefined()
      expect(toast!.tone).toBe('err')
      expect(toast!.text).toBe(tc.expected)
      expect(toast!.text.trim()).not.toBe('Conflict')
      expect(toast!.text).not.toMatch(/^Conflict(?:\s*[:\-—]|$)/i)
    }
  })

  // -------------------------------------------------------------------------
  // INV-D81-08: DeleteSpeechCredential across TauriTransport, DemoW35, VoiceInputTab & SpeechOutputSection
  // -------------------------------------------------------------------------
  it('INV-D81-08: TauriTransport validates delete_speech_credential and DemoW35 clears stored credentials idempotently', async () => {
    const invoked: Array<{ cmd: string; args?: Record<string, unknown> }> = []
    const mockBridge: TauriBridge = {
      invoke: async <T,>(cmd: string, args?: Record<string, unknown>): Promise<T> => {
        invoked.push({ cmd, args })
        const frame = args?.frame as { request_id: string }
        return {
          type: 'command_ack',
          request_id: frame.request_id,
          result: {
            op: 'speech_credential_deleted',
            config: {
              stt_provider_key_states: [{ provider: 'doubao_speech', key_state: { kind: 'missing' } }],
              tts_engine: 'doubao_tts3',
              allow_local_tts_fallback: true,
            },
          },
        } as T
      },
      listen: async () => () => {},
    }
    const tauri = new TauriTransport(mockBridge)

    // Invalid provider rejected client-side BEFORE hitting Tauri IPC
    await expect(
      tauri.command({
        op: 'delete_speech_credential',
        provider: 'invalid_provider' as SpeechCredentialProvider,
      }),
    ).rejects.toMatchObject({ code: 'validation_failed' })
    expect(invoked).toHaveLength(0)

    // Valid provider passes validation and reaches hex_command
    const tauriRes = await tauri.command({
      op: 'delete_speech_credential',
      provider: 'doubao_speech',
    })
    expect(tauriRes.op).toBe('speech_credential_deleted')
    expect(invoked).toHaveLength(1)
    expect(invoked[0]!.cmd).toBe('hex_command')

    // DemoW35Controller: enroll -> stored -> delete -> missing -> second delete idempotent
    const prep = await demo.command({ op: 'prepare_speech_credential', provider: 'doubao_speech' })
    expect(prep.op).toBe('speech_credential_prepared')
    if (prep.op !== 'speech_credential_prepared') return
    const enrolled = await demo.enrollSpeechCredential({
      provider: 'doubao_speech',
      challengeId: prep.challenge.challenge_id,
    })
    await demo.command({ op: 'save_speech_config', receipt_id: enrolled.credential_receipt_id, patch: {} })

    const del1 = await demo.command({ op: 'delete_speech_credential', provider: 'doubao_speech' })
    expect(del1.op).toBe('speech_credential_deleted')
    if (del1.op === 'speech_credential_deleted') {
      const entry = del1.config.stt_provider_key_states?.find((e) => e.provider === 'doubao_speech')
      expect(entry?.key_state.kind).toBe('missing')
    }
    // Idempotent second call when already missing
    const del2 = await demo.command({ op: 'delete_speech_credential', provider: 'doubao_speech' })
    expect(del2.op).toBe('speech_credential_deleted')
  })

  it('INV-D81-08: VoiceInputTab & SpeechOutputSection render neutral remove key buttons with re-entry guard, state refresh & toast', async () => {
    const storedConfig: SpeechConfigView = {
      tts_engine: 'doubao_tts3',
      allow_local_tts_fallback: true,
      doubao_config: {
        asr_resource_id: 'volc.seedasr.sauc.duration',
        tts_resource_id: 'seed_tts30',
        default_speaker_id: 'multi_female_vv_v3_uranus_bigtts',
        use_sse_fallback: false,
      },
      stt_provider_key_states: [
        {
          provider: 'doubao_speech',
          key_state: { kind: 'stored', fingerprint_redacted: 'ref-aabbccddeeff' },
        },
        {
          provider: 'open_ai_speech',
          key_state: { kind: 'stored', fingerprint_redacted: 'ref-112233445566' },
        },
      ],
    }
    const clearedConfig: SpeechConfigView = {
      ...storedConfig,
      stt_provider_key_states: [
        { provider: 'doubao_speech', key_state: { kind: 'missing' } },
        {
          provider: 'open_ai_speech',
          key_state: { kind: 'stored', fingerprint_redacted: 'ref-112233445566' },
        },
      ],
    }

    let currentConfig: SpeechConfigView = storedConfig
    let deleteCalls = 0
    let sttRefreshCalls = 0
    let resolveDelete!: (res: CommandResponse) => void
    const wrapped = wrapClient(demo, {
      query: async (req: QueryRequest) => {
        if (req.op === 'get_speech_config') return { op: 'speech_config', config: currentConfig }
        if (req.op === 'list_stt_models') {
          sttRefreshCalls += 1
          return demo.query(req)
        }
        return demo.query(req)
      },
      command: async (cmd: CommandRequest) => {
        if (cmd.op === 'delete_speech_credential') {
          deleteCalls += 1
          return new Promise<CommandResponse>((resolve) => {
            resolveDelete = resolve
          })
        }
        return demo.command(cmd)
      },
    })
    await useAppStore.getState().setClient(wrapped)
    await act(async () => {
      useAppStore.setState((s) => ({
        speechConfig: storedConfig,
        speechRouteTestResult: {
          kind: 'tts',
          ok: true,
          diagnostic_code: 'ok',
          latency_ms: 120,
          summary: 'Verified previously',
        },
        toasts: [],
        appSettings: {
          ...s.appSettings,
          voice: {
            enabled_track: 'cloud',
            active_engine: 'doubao_asr',
            language_hint: 'auto',
            custom_hotwords: [],
            ai_polish_enabled: true,
          },
        },
      }))
    })

    const el = await mountNode(<VoiceInputTab />)
    const voiceRemoveBtn = el.querySelector<HTMLButtonElement>('[data-voice-remove-speech-key="doubao_asr"]')!
    const outputRemoveBtn = el.querySelector<HTMLButtonElement>('[data-speech-remove-btn="doubao_speech"]')!
    expect(voiceRemoveBtn).not.toBeNull()
    expect(outputRemoveBtn).not.toBeNull()
    expect(voiceRemoveBtn.textContent).toContain(i18n.t('voice.removeCredential'))
    expect(outputRemoveBtn.textContent).toContain(i18n.t('voice.removeCredential'))
    // Neutral styling (no destructive red accent classes)
    expect(voiceRemoveBtn.className).not.toContain('text-red')
    expect(outputRemoveBtn.className).not.toContain('text-red')

    sttRefreshCalls = 0
    // Double-click re-entry guard: second click while in-flight is ignored
    await act(async () => {
      outputRemoveBtn.click()
      voiceRemoveBtn.click()
    })
    expect(deleteCalls).toBe(1)
    expect(outputRemoveBtn.getAttribute('aria-disabled')).toBe('true')
    expect(outputRemoveBtn.getAttribute('aria-busy')).toBe('true')
    expect(voiceRemoveBtn.getAttribute('aria-disabled')).toBe('true')
    expect(voiceRemoveBtn.getAttribute('aria-busy')).toBe('true')

    // Additional click while in-flight stays blocked by inert guard and store re-entry guard
    await act(async () => {
      outputRemoveBtn.click()
    })
    expect(deleteCalls).toBe(1)

    await act(async () => {
      resolveDelete({ op: 'speech_credential_deleted', config: clearedConfig })
      await Promise.resolve()
      await Promise.resolve()
    })

    expect(sttRefreshCalls).toBe(1)
    expect(useAppStore.getState().speechRouteTestResult).toBeNull()
    expect(
      useAppStore
        .getState()
        .speechConfig?.stt_provider_key_states?.find((e) => e.provider === 'doubao_speech')?.key_state.kind,
    ).toBe('missing')
    expect(useAppStore.getState().toasts.some((t) => t.tone === 'ok' && t.text === i18n.t('voice.credentialRemovedToast'))).toBe(
      true,
    )
    expect(el.querySelector('[data-speech-remove-btn="doubao_speech"]')).toBeNull()
    expect(el.querySelector('[data-voice-remove-speech-key="doubao_asr"]')).toBeNull()

    // Standalone SpeechOutputSection also renders remove button for non-Doubao stored provider (e.g. open_ai_speech)
    currentConfig = { ...clearedConfig, tts_engine: 'open_ai_tts' }
    await act(async () => {
      useAppStore.setState({
        speechConfig: currentConfig,
      })
    })
    const outEl = await mountNode(<SpeechOutputSection />)
    expect(outEl.querySelector('[data-speech-remove-btn="open_ai_speech"]')).not.toBeNull()
  })

  // -------------------------------------------------------------------------
  // R2 Blocker B1: ConnectionStatusBanner retry-in-flight & failed-retry suppression
  // -------------------------------------------------------------------------
  it('B1: ConnectionStatusBanner keeps reconnecting banner + loading Retry button while retrying, never flashes restored on retry failure, and shows restored only after retry succeeds', async () => {
    vi.useFakeTimers()

    // Cold start with bootstrapping: true -> false (no prior connectionError) never shows restored banner
    await act(async () => {
      useAppStore.setState({ connectionError: null, bootstrapping: true })
    })
    const el = await mountNode(<ConnectionStatusBanner />)
    expect(el.querySelector('[data-slot="connection-status-banner"]')).toBeNull()
    expect(el.querySelector('[data-slot="d21-restored-banner"]')).toBeNull()

    await act(async () => {
      useAppStore.setState({ connectionError: null, bootstrapping: false })
    })
    expect(el.querySelector('[data-slot="connection-status-banner"]')).toBeNull()
    expect(el.querySelector('[data-slot="d21-restored-banner"]')).toBeNull()

    // Disconnect occurs -> reconnecting banner shown with Retry button
    const disconnectErr = {
      code: 'backend_unavailable' as const,
      message: 'Daemon disconnected',
      retryable: true,
      recovery_action: { kind: 'retry' as const },
    }
    await act(async () => {
      useAppStore.setState({ connectionError: disconnectErr, bootstrapping: false })
    })
    expect(el.querySelector('[data-slot="connection-status-banner"]')).not.toBeNull()
    expect(el.querySelector('[data-slot="d21-restored-banner"]')).toBeNull()

    // User clicks Retry -> store synchronously sets { connectionError: null, bootstrapping: true }
    await act(async () => {
      useAppStore.setState({ connectionError: null, bootstrapping: true })
    })
    expect(el.querySelector('[data-slot="d21-restored-banner"]')).toBeNull()
    const retryBanner = el.querySelector('[data-slot="connection-status-banner"]')
    expect(retryBanner).not.toBeNull()
    const retryBtn = retryBanner!.querySelector<HTMLButtonElement>('[data-connection-retry-btn]')!
    expect(retryBtn).not.toBeNull()
    expect(retryBtn.getAttribute('aria-busy')).toBe('true')

    // Retry fails -> { connectionError: disconnectErr, bootstrapping: false } -> still 0 restored banner
    await act(async () => {
      useAppStore.setState({ connectionError: disconnectErr, bootstrapping: false })
    })
    expect(el.querySelector('[data-slot="d21-restored-banner"]')).toBeNull()
    expect(el.querySelector('[data-slot="connection-status-banner"]')).not.toBeNull()
    expect(el.querySelector<HTMLButtonElement>('[data-connection-retry-btn]')!.getAttribute('aria-busy')).toBeNull()

    // Second retry enters bootstrapping -> still reconnecting banner, 0 restored banner
    await act(async () => {
      useAppStore.setState({ connectionError: null, bootstrapping: true })
    })
    expect(el.querySelector('[data-slot="d21-restored-banner"]')).toBeNull()
    expect(el.querySelector('[data-slot="connection-status-banner"]')).not.toBeNull()

    // Retry succeeds -> { connectionError: null, bootstrapping: false } -> renders d21-restored-banner
    await act(async () => {
      useAppStore.setState({ connectionError: null, bootstrapping: false })
    })
    expect(el.querySelector('[data-slot="connection-status-banner"]')).toBeNull()
    expect(el.querySelector('[data-slot="d21-restored-banner"]')).not.toBeNull()

    await act(async () => {
      vi.advanceTimersByTime(5_050)
    })
    expect(el.querySelector('[data-slot="d21-restored-banner"]')).toBeNull()
  })

  // -------------------------------------------------------------------------
  // R2 Blocker B2(a): Stale in-flight refreshSpeechConfig never resurrects deleted credential
  // -------------------------------------------------------------------------
  it('B2(a): stale in-flight refreshSpeechConfig resolving after deleteSpeechCredential cannot resurrect deleted key', async () => {
    const staleStoredConfig: SpeechConfigView = {
      tts_engine: 'doubao_tts3',
      allow_local_tts_fallback: true,
      stt_provider_key_states: [
        { provider: 'doubao_speech', key_state: { kind: 'stored', fingerprint_redacted: 'ref-oldstale1234' } },
      ],
    }
    const deletedConfig: SpeechConfigView = {
      tts_engine: 'doubao_tts3',
      allow_local_tts_fallback: true,
      stt_provider_key_states: [{ provider: 'doubao_speech', key_state: { kind: 'missing' } }],
    }

    let resolveStaleRefresh!: (res: QueryResponse) => void
    let markRefreshStarted!: () => void
    const refreshStarted = new Promise<void>((resolve) => {
      markRefreshStarted = resolve
    })
    const wrapped = wrapClient(demo, {
      query: async (req: QueryRequest) => {
        if (req.op === 'get_speech_config') {
          markRefreshStarted()
          return new Promise<QueryResponse>((resolve) => {
            resolveStaleRefresh = resolve
          })
        }
        return demo.query(req)
      },
      command: async (cmd: CommandRequest) => {
        if (cmd.op === 'delete_speech_credential') {
          return { op: 'speech_credential_deleted', config: deletedConfig }
        }
        return demo.command(cmd)
      },
    })
    await useAppStore.getState().setClient(wrapped)
    useAppStore.setState({ speechConfig: staleStoredConfig })

    const refreshPromise = useAppStore.getState().refreshSpeechConfig()
    await refreshStarted

    const deleted = await useAppStore.getState().deleteSpeechCredential('doubao_speech')
    expect(deleted).toBe(true)
    expect(
      useAppStore
        .getState()
        .speechConfig?.stt_provider_key_states?.find((e) => e.provider === 'doubao_speech')?.key_state.kind,
    ).toBe('missing')

    // Late stale refresh resolves with old `stored` snapshot -> MUST be ignored
    resolveStaleRefresh({ op: 'speech_config', config: staleStoredConfig })
    await refreshPromise

    expect(
      useAppStore
        .getState()
        .speechConfig?.stt_provider_key_states?.find((e) => e.provider === 'doubao_speech')?.key_state.kind,
    ).toBe('missing')
  })

  // -------------------------------------------------------------------------
  // R2 Blocker B2(b): Concurrent saveSpeechConfig + deleteSpeechCredential converges immediately & reconciles
  // -------------------------------------------------------------------------
  it('B2(b): concurrent saveSpeechConfig + deleteSpeechCredential converges deleted key to missing immediately without clobbering toggle and reconciles via refreshSpeechConfig', async () => {
    const initialStoredConfig: SpeechConfigView = {
      tts_engine: 'doubao_tts3',
      allow_local_tts_fallback: true,
      stt_provider_key_states: [
        { provider: 'doubao_speech', key_state: { kind: 'stored', fingerprint_redacted: 'ref-aabbccddeeff' } },
        { provider: 'open_ai_speech', key_state: { kind: 'stored', fingerprint_redacted: 'ref-112233445566' } },
      ],
    }
    const saveReturnedConfig: SpeechConfigView = {
      ...initialStoredConfig,
      allow_local_tts_fallback: false,
    }
    const deleteReturnedConfig: SpeechConfigView = {
      tts_engine: 'doubao_tts3',
      allow_local_tts_fallback: true,
      stt_provider_key_states: [
        { provider: 'doubao_speech', key_state: { kind: 'missing' } },
        { provider: 'open_ai_speech', key_state: { kind: 'stored', fingerprint_redacted: 'ref-112233445566' } },
      ],
    }
    const canonicalConfig: SpeechConfigView = {
      tts_engine: 'doubao_tts3',
      allow_local_tts_fallback: false,
      stt_provider_key_states: [
        { provider: 'doubao_speech', key_state: { kind: 'missing' } },
        { provider: 'open_ai_speech', key_state: { kind: 'stored', fingerprint_redacted: 'ref-112233445566' } },
      ],
    }

    let resolveDelete!: (res: CommandResponse) => void
    let markDeleteStarted!: () => void
    const deleteStarted = new Promise<void>((resolve) => {
      markDeleteStarted = resolve
    })
    let reconcileRefreshCalls = 0
    let resolveReconcileRefresh!: (res: QueryResponse) => void
    let markReconcileStarted!: () => void
    const reconcileStarted = new Promise<void>((resolve) => {
      markReconcileStarted = resolve
    })

    const wrapped = wrapClient(demo, {
      query: async (req: QueryRequest) => {
        if (req.op === 'get_speech_config') {
          reconcileRefreshCalls += 1
          markReconcileStarted()
          return new Promise<QueryResponse>((resolve) => {
            resolveReconcileRefresh = resolve
          })
        }
        return demo.query(req)
      },
      command: async (cmd: CommandRequest) => {
        if (cmd.op === 'delete_speech_credential') {
          markDeleteStarted()
          return new Promise<CommandResponse>((resolve) => {
            resolveDelete = resolve
          })
        }
        if (cmd.op === 'save_speech_config') {
          return { op: 'speech_config_saved', config: saveReturnedConfig }
        }
        return demo.command(cmd)
      },
    })
    await useAppStore.getState().setClient(wrapped)
    useAppStore.setState({ speechConfig: initialStoredConfig })

    // 1. Start deleteSpeechCredential (in-flight)
    const deletePromise = useAppStore.getState().deleteSpeechCredential('doubao_speech')
    await deleteStarted

    // 2. Concurrent saveSpeechConfig completes first (bumps speechSaveGen, toggles allow_local_tts_fallback=false with stale stored key)
    const saved = await useAppStore.getState().saveSpeechConfig({ allow_local_tts_fallback: false })
    expect(saved?.allow_local_tts_fallback).toBe(false)

    // 3. Delete completes -> immediately converges doubao_speech to missing while preserving allow_local_tts_fallback=false & other provider keys
    resolveDelete({ op: 'speech_credential_deleted', config: deleteReturnedConfig })
    const ok = await deletePromise
    expect(ok).toBe(true)

    const mergedCfg = useAppStore.getState().speechConfig!
    expect(mergedCfg.allow_local_tts_fallback).toBe(false)
    expect(mergedCfg.stt_provider_key_states?.find((e) => e.provider === 'doubao_speech')?.key_state.kind).toBe(
      'missing',
    )
    expect(mergedCfg.stt_provider_key_states?.find((e) => e.provider === 'open_ai_speech')?.key_state.kind).toBe(
      'stored',
    )

    // 4. Canonical refreshSpeechConfig reconciliation was triggered
    await reconcileStarted
    expect(reconcileRefreshCalls).toBe(1)
    resolveReconcileRefresh({ op: 'speech_config', config: canonicalConfig })
    await Promise.resolve()
    await Promise.resolve()
    expect(useAppStore.getState().speechConfig?.allow_local_tts_fallback).toBe(false)
    expect(
      useAppStore
        .getState()
        .speechConfig?.stt_provider_key_states?.find((e) => e.provider === 'doubao_speech')?.key_state.kind,
    ).toBe('missing')
  })

  // -------------------------------------------------------------------------
  // R2 Blocker B2(c): Enroll/delete mutex blocks deleteSpeechCredential while enrolling same provider
  // -------------------------------------------------------------------------
  it('B2(c): deleteSpeechCredential returns false without sending command while speechEnrollingProvider matches provider', async () => {
    let deleteCommandCalls = 0
    const wrapped = wrapClient(demo, {
      command: async (cmd: CommandRequest) => {
        if (cmd.op === 'delete_speech_credential') {
          deleteCommandCalls += 1
        }
        return demo.command(cmd)
      },
    })
    await useAppStore.getState().setClient(wrapped)
    useAppStore.setState({ speechEnrollingProvider: 'doubao_speech' })

    const blocked = await useAppStore.getState().deleteSpeechCredential('doubao_speech')
    expect(blocked).toBe(false)
    expect(deleteCommandCalls).toBe(0)
  })

  // -------------------------------------------------------------------------
  // 7-Locale Parity, CJK Leak Guard & D59 Forbidden Word Guard
  // -------------------------------------------------------------------------
  it('enforces 7-locale parity, placeholder parity, 0 CJK leaks in non-CJK locales, and 0 D59 forbidden words', () => {
    const locales: Record<string, Record<string, unknown>> = {
      en: enLocale,
      es: esLocale,
      fr: frLocale,
      ja: jaLocale,
      pt: ptLocale,
      'zh-CN': zhCnLocale,
      'zh-TW': zhTwLocale,
    }
    const enFlat = flattenLocale(enLocale)
    const d81Keys = [
      'providers.statusVerified',
      'providers.statusReady_zero',
      'providers.statusReady_one',
      'providers.statusReady_other',
      'providers.deleteInUseError',
      'voice.removeCredential',
      'voice.credentialRemovedToast',
    ]
    const cjkRe = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/
    const d59ForbiddenRe = /relay|中继|中转|中轉|リレー|relais|retransm|proxy|代理/i
    const nonCjkLocales = new Set(['en', 'es', 'fr', 'pt'])

    for (const [lang, json] of Object.entries(locales)) {
      const flat = flattenLocale(json)
      expect(flat.size, `${lang} key count`).toBe(enFlat.size)
      for (const [k, enVal] of enFlat) {
        const val = flat.get(k)
        expect(val, `${lang}:${k} defined`).toBeDefined()
        expect(val!.trim().length, `${lang}:${k} non-empty`).toBeGreaterThan(0)
        expect(placeholdersOf(val!), `${lang}:${k} placeholders`).toEqual(placeholdersOf(enVal))
        if (nonCjkLocales.has(lang)) {
          expect(cjkRe.test(val!), `${lang}:${k} CJK leak`).toBe(false)
        }
      }
      for (const key of d81Keys) {
        const val = flat.get(key)!
        expect(d59ForbiddenRe.test(val), `${lang}:${key} D59 forbidden word`).toBe(false)
      }
      expect(placeholdersOf(flat.get('providers.statusVerified')!), `${lang}:statusVerified no until`).toEqual(['ms'])
      expect(placeholdersOf(flat.get('providers.statusReady_one')!), `${lang}:statusReady_one placeholders`).toEqual([
        'count',
        'ms',
      ])
      expect(
        placeholdersOf(flat.get('providers.statusReady_other')!),
        `${lang}:statusReady_other placeholders`,
      ).toEqual(['count', 'ms'])
    }
  })
})
