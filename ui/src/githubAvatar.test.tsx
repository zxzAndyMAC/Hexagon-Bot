// Track B regression suite for item:980 GitHub Avatar UI (INV-GH-AVATAR-04..06).
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  Bot,
  CommandRequest,
  ConnectorView,
  GitRemoteInfo,
  QueryRequest,
} from '@hexagon/protocol-ts'
import '@/i18n'
import i18n from '@/i18n'
import { useAppStore } from '@/store'
import { DemoTransport, ProtocolErrorException } from '@/transport'
import { DEMO_GITHUB_AVATAR_HASH, demoSha256Hex } from '@/transport/demoW3Seed'
import { TooltipProvider } from '@/components/ui/tooltip'
import { GitHubAvatar } from '@/components/ui/GitHubAvatar'
import { ConnectorsMcpSkillsTab } from '@/components/settings/ConnectorsMcpSkillsTab'
import { GitHubSummarySection } from '@/components/views/GitHubSummarySection'
import { GitHubCreatePrDialog } from '@/components/views/GitHubCreatePrDialog'
import { BotCapabilitiesTab } from '@/components/bots/BotCapabilitiesTab'

;(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let host: HTMLDivElement | null = null
let root: Root | null = null

const originalCreateObjectURL = URL.createObjectURL
const originalRevokeObjectURL = URL.revokeObjectURL
const originalImage = globalThis.Image

async function flush(ticks = 4): Promise<void> {
  for (let i = 0; i < ticks; i += 1) {
    await act(async () => {
      await Promise.resolve()
      await new Promise((r) => setTimeout(r, 0))
    })
  }
}

async function mountNode(node: ReactNode): Promise<HTMLDivElement> {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  if (host) {
    host.remove()
    host = null
  }
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => {
    root!.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return host
}

function stubLoadedImages(): void {
  class InstantLoadImage {
    complete = false
    naturalWidth = 0
    crossOrigin: string | null = null
    referrerPolicy = ''
    private _src = ''
    get src(): string {
      return this._src
    }
    set src(value: string) {
      this._src = value
      this.complete = true
      this.naturalWidth = value.startsWith('blob:') ? 128 : 0
    }
    addEventListener(): void {}
    removeEventListener(): void {}
  }
  globalThis.Image = InstantLoadImage as unknown as typeof Image
}

function assertNoExternalHttpsImgSrc(container: ParentNode): void {
  const imgs = [...container.querySelectorAll('img')]
  for (const img of imgs) {
    const src = img.getAttribute('src') ?? ''
    expect(src.startsWith('http://') || src.startsWith('https://')).toBe(false)
  }
}

beforeEach(async () => {
  localStorage.clear()
  await i18n.changeLanguage('en')
  let blobSeq = 0
  URL.createObjectURL = vi.fn(() => `blob:http://localhost/gh-avatar-${++blobSeq}`)
  URL.revokeObjectURL = vi.fn()
})

afterEach(async () => {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  if (host) {
    host.remove()
    host = null
  }
  await act(async () => {
    useAppStore.getState().revokeAllMediaUrls()
    useAppStore.setState({ toasts: [], connectors: [] })
  })
  URL.createObjectURL = originalCreateObjectURL
  URL.revokeObjectURL = originalRevokeObjectURL
  globalThis.Image = originalImage
  vi.restoreAllMocks()
})

describe('INV-GH-AVATAR-04: UI revocation, account switch & stillReferenced protection', () => {
  it('revokes stale blob URLs on disconnectConnector, account switch (@alice -> @bob), and refreshConnectors diff', async () => {
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().refreshConnectors()
    })

    const initialGh = useAppStore.getState().connectors.find((c) => c.kind === 'github')
    expect(initialGh?.avatar_hash).toBe(DEMO_GITHUB_AVATAR_HASH)
    const initialBlob = await useAppStore.getState().loadAvatarUrl(DEMO_GITHUB_AVATAR_HASH)
    expect(initialBlob?.startsWith('blob:')).toBe(true)
    expect(useAppStore.getState().avatarBlobUrlsByHash[DEMO_GITHUB_AVATAR_HASH]).toBe(initialBlob)

    // 1. disconnectConnector immediately revokes the cached blob URL
    const revokeSpy = vi.mocked(URL.revokeObjectURL)
    revokeSpy.mockClear()
    const disconnected = await useAppStore.getState().disconnectConnector(initialGh!.id, initialGh!.rev)
    expect(disconnected).toBe(true)
    expect(revokeSpy).toHaveBeenCalledWith(initialBlob)
    expect(useAppStore.getState().avatarBlobUrlsByHash[DEMO_GITHUB_AVATAR_HASH]).toBeUndefined()
    const afterDisconnect = useAppStore.getState().connectors.find((c) => c.id === initialGh!.id)
    expect(afterDisconnect?.status).toBe('disconnected')
    expect(afterDisconnect?.account_display).toBeNull()
    expect(afterDisconnect?.avatar_hash).toBeNull()

    // 2. Account switch (@alice -> @bob) via completeConnectorAuth revokes @alice blob URL with 0 residual
    const hashAlice = demoSha256Hex('alice-avatar')
    const hashBob = demoSha256Hex('bob-avatar')
    const aliceBlob = 'blob:http://localhost/alice-cached'
    const aliceConnector: ConnectorView = {
      id: 'conn-github',
      kind: 'github',
      display_name: 'GitHub',
      status: 'connected',
      account_display: '@alice',
      avatar_hash: hashAlice,
      scopes: ['repo'],
      brand_key: 'github',
      rev: 5,
    }
    const bobConnector: ConnectorView = {
      ...aliceConnector,
      account_display: '@bob',
      avatar_hash: hashBob,
      rev: 6,
    }
    useAppStore.setState({
      connectors: [aliceConnector],
      avatarBlobUrlsByHash: { [hashAlice]: aliceBlob },
    })

    const origCommand = demo.command.bind(demo)
    const cmdSpy = vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest) => {
      if (req.op === 'prepare_connector_auth') {
        return {
          op: 'connector_auth_prepared',
          plan: {
            connector_id: 'conn-github',
            kind: 'github',
            challenge_id: 'chal-switch',
            requested_scopes: ['repo'],
            auth_url_hint: 'https://oauth.hexagon.local/github',
            uses_local_delegate: true,
            expires_at_ms: Date.now() + 60_000,
          },
        }
      }
      if (req.op === 'complete_connector_auth') {
        return {
          op: 'connector_auth_completed',
          connector: bobConnector,
        }
      }
      return origCommand(req)
    })

    revokeSpy.mockClear()
    const switched = await useAppStore.getState().connectConnector('github', ['repo'], 'conn-github')
    expect(switched?.account_display).toBe('@bob')
    expect(switched?.avatar_hash).toBe(hashBob)
    expect(revokeSpy).toHaveBeenCalledWith(aliceBlob)
    expect(useAppStore.getState().avatarBlobUrlsByHash[hashAlice]).toBeUndefined()
    cmdSpy.mockRestore()

    // 3. refreshConnectors diff revokes replaced/removed connector avatar hashes
    const bobBlob = 'blob:http://localhost/bob-cached'
    useAppStore.setState({
      connectors: [bobConnector],
      avatarBlobUrlsByHash: { [hashBob]: bobBlob },
    })
    const origQuery = demo.query.bind(demo)
    const querySpy = vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest) => {
      if (req.op === 'list_connectors') {
        return {
          op: 'connector_list',
          connectors: [{ ...bobConnector, status: 'disconnected', account_display: null, avatar_hash: null, rev: 7 }],
        }
      }
      return origQuery(req)
    })
    revokeSpy.mockClear()
    await useAppStore.getState().refreshConnectors()
    expect(revokeSpy).toHaveBeenCalledWith(bobBlob)
    expect(useAppStore.getState().avatarBlobUrlsByHash[hashBob]).toBeUndefined()
    querySpy.mockRestore()
  })

  it('protects shared active connector hashes in stillReferenced across mediaAssetsSlice and servicesSlice', async () => {
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
      await useAppStore.getState().refreshConnectors()
    })

    const sharedHash = DEMO_GITHUB_AVATAR_HASH
    const sharedBlob = await useAppStore.getState().loadAvatarUrl(sharedHash)
    expect(sharedBlob?.startsWith('blob:')).toBe(true)

    const bot = useAppStore.getState().bots[0]
    expect(bot).toBeDefined()
    useAppStore.setState((s) => ({
      bots: s.bots.map((b) =>
        b.bot_id === bot.bot_id
          ? { ...b, avatar: { hash: sharedHash, mime_type: 'image/png', updated_at_ms: Date.now() } }
          : b,
      ),
    }))

    // Deleting bot avatar MUST NOT revoke the blob URL while conn-github still references sharedHash
    const revokeSpy = vi.mocked(URL.revokeObjectURL)
    revokeSpy.mockClear()
    const deleted = await useAppStore.getState().deleteAvatar({ kind: 'bot', bot_id: bot.bot_id })
    expect(deleted).toBe(true)
    expect(revokeSpy).not.toHaveBeenCalledWith(sharedBlob)
    expect(useAppStore.getState().avatarBlobUrlsByHash[sharedHash]).toBe(sharedBlob)

    // Re-attach to bot and disconnect connector: bot still references sharedHash so connector disconnect MUST NOT revoke
    useAppStore.setState((s) => ({
      bots: s.bots.map((b) =>
        b.bot_id === bot.bot_id
          ? { ...b, avatar: { hash: sharedHash, mime_type: 'image/png', updated_at_ms: Date.now() } }
          : b,
      ),
    }))
    const ghConn = useAppStore.getState().connectors.find((c) => c.kind === 'github')!
    revokeSpy.mockClear()
    await useAppStore.getState().disconnectConnector(ghConn.id, ghConn.rev)
    expect(revokeSpy).not.toHaveBeenCalledWith(sharedBlob)
    expect(useAppStore.getState().avatarBlobUrlsByHash[sharedHash]).toBe(sharedBlob)
  })
})

describe('INV-GH-AVATAR-05: non-blocking offline / 404 fallback & zero retry loop', () => {
  it('renders initial / GitHub icon fallback with 0 error toasts and <= 1 load attempt per hash', async () => {
    const demo = new DemoTransport({ streamDelayMs: 0 })
    const missingHash = demoSha256Hex('missing-404-avatar')
    const origQuery = demo.query.bind(demo)
    const querySpy = vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest) => {
      if (req.op === 'read_avatar' && req.avatar_hash === missingHash) {
        throw new ProtocolErrorException({
          code: 'not_found',
          message: 'Avatar not found',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return origQuery(req)
    })

    await act(async () => {
      await useAppStore.getState().setClient(demo)
      useAppStore.setState({ toasts: [] })
    })

    const el = await mountNode(<GitHubAvatar size={28} avatarHash={missingHash} handle="@octocat" />)
    await flush()

    // Re-render multiple times with the same failing hash: MUST NOT trigger an infinite retry loop
    await act(async () => {
      root!.render(
        <TooltipProvider delayDuration={0}>
          <GitHubAvatar size={28} avatarHash={missingHash} handle="@octocat" className="ring-2" />
        </TooltipProvider>,
      )
    })
    await flush()

    const readCallsForMissing = querySpy.mock.calls.filter(
      ([req]) => req.op === 'read_avatar' && req.avatar_hash === missingHash,
    )
    expect(readCallsForMissing).toHaveLength(1)
    expect(el.querySelector('[data-github-avatar-initial]')?.textContent).toBe('O')
    expect(useAppStore.getState().toasts).toHaveLength(0)
    assertNoExternalHttpsImgSrc(el)

    // Without handle, gracefully falls back to GitHub ProviderIcon
    const noHandleEl = await mountNode(<GitHubAvatar size={24} avatarHash={missingHash} handle={null} />)
    await flush()
    expect(noHandleEl.querySelector('[data-github-avatar-initial]')).toBeNull()
    expect(noHandleEl.querySelector('[data-provider-icon="github"]')).not.toBeNull()
    expect(useAppStore.getState().toasts).toHaveLength(0)
    assertNoExternalHttpsImgSrc(noHandleEl)

    // Switching avatarHash prop cleanly triggers a single loadAvatarUrl fetch sequence for the new hash
    stubLoadedImages()
    await act(async () => {
      root!.render(
        <TooltipProvider delayDuration={0}>
          <GitHubAvatar size={24} avatarHash={DEMO_GITHUB_AVATAR_HASH} handle="@hexagon-dev" />
        </TooltipProvider>,
      )
    })
    await flush()
    const validZeroOffsetCalls = querySpy.mock.calls.filter(
      ([req]) => req.op === 'read_avatar' && req.avatar_hash === DEMO_GITHUB_AVATAR_HASH && req.offset === 0,
    )
    expect(validZeroOffsetCalls).toHaveLength(1)
    const img = noHandleEl.querySelector('img')
    expect(img?.getAttribute('src')?.startsWith('blob:')).toBe(true)
    assertNoExternalHttpsImgSrc(noHandleEl)
  })
})

describe('INV-GH-AVATAR-06: 4 display sites, strict blob: CSP boundary & demo round-trip', () => {
  it('enforces fail-closed blob:-only rendering (rejects poisoned https:// URL)', async () => {
    stubLoadedImages()
    const poisonedHash = demoSha256Hex('poisoned-https-avatar')
    useAppStore.setState({
      avatarBlobUrlsByHash: { [poisonedHash]: 'https://avatars.githubusercontent.com/u/999999?s=128' },
    })

    const el = await mountNode(<GitHubAvatar size={28} avatarHash={poisonedHash} handle="@alice" />)
    await flush()
    expect(el.querySelector('img')).toBeNull()
    expect(el.querySelector('[data-github-avatar-initial]')?.textContent).toBe('A')
    assertNoExternalHttpsImgSrc(el)
  })

  it('renders strict blob: avatars across all 4 display sites (28px, 20px + compact, 20px, 20px)', async () => {
    stubLoadedImages()
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
      await useAppStore.getState().refreshConnectors()
    })

    const loadedUrl = await useAppStore.getState().loadAvatarUrl(DEMO_GITHUB_AVATAR_HASH)
    expect(loadedUrl?.startsWith('blob:')).toBe(true)

    // Site 1: Settings -> Connectors -> GitHub card (28px connected; 24px ProviderIcon when disconnected)
    const connectorsEl = await mountNode(<ConnectorsMcpSkillsTab mode="connectors" />)
    await flush()
    const ghCard = connectorsEl.querySelector('[data-connector-card="github"]')!
    const cardAvatar = ghCard.querySelector('[data-connector-github-avatar] [data-slot="github-avatar"]')
    expect(cardAvatar?.getAttribute('data-avatar-size')).toBe('28')
    const cardImg = cardAvatar?.querySelector('img')
    expect(cardImg?.getAttribute('src')).toBe(loadedUrl)
    expect(ghCard.textContent).toContain('@hexagon-dev')
    assertNoExternalHttpsImgSrc(connectorsEl)

    // Site 2: GitHubSummarySection (normal + compact mode, 20px)
    const remote: GitRemoteInfo = {
      host: 'github.com',
      owner: 'hexagon',
      repo: 'app',
      remote_name: 'origin',
    }
    const summaryEl = await mountNode(
      <GitHubSummarySection
        scopeId="scope-demo"
        compact={false}
        resolvedRemote={remote}
        remoteLoaded
        activeHeadSha="abc1234"
        canCreatePr
        onOpenCreatePr={() => {}}
        onRefresh={() => {}}
      />,
    )
    await flush()
    const summaryAccount = summaryEl.querySelector('[data-github-summary-account]')!
    expect(summaryAccount.querySelector('[data-slot="github-avatar"]')?.getAttribute('data-avatar-size')).toBe('20')
    expect(summaryAccount.querySelector('img')?.getAttribute('src')).toBe(loadedUrl)
    expect(summaryAccount.textContent).toContain('@hexagon-dev')
    assertNoExternalHttpsImgSrc(summaryEl)

    const compactSummaryEl = await mountNode(
      <GitHubSummarySection
        scopeId="scope-demo"
        compact
        resolvedRemote={remote}
        remoteLoaded
        activeHeadSha="abc1234"
        canCreatePr
        onOpenCreatePr={() => {}}
        onRefresh={() => {}}
      />,
    )
    await flush()
    const compactAccount = compactSummaryEl.querySelector('[data-github-summary-account]')!
    expect(compactAccount.getAttribute('title')).toBe('@hexagon-dev')
    expect(compactAccount.querySelector('[data-slot="github-avatar"]')?.getAttribute('data-avatar-size')).toBe('20')
    expect(compactAccount.querySelector('img')?.getAttribute('src')).toBe(loadedUrl)
    expect(compactAccount.textContent).not.toContain('@hexagon-dev')
    assertNoExternalHttpsImgSrc(compactSummaryEl)

    // Site 3: GitHubCreatePrDialog (20px + @login in DialogDescription)
    await mountNode(
      <GitHubCreatePrDialog
        open
        onOpenChange={() => {}}
        scopeId="scope-demo"
        resolvedRemote={remote}
        activeWorktrees={[]}
        onCreated={() => {}}
      />,
    )
    await flush()
    const prDialog = document.querySelector('[data-slot="github-create-pr-dialog"]')!
    const prAccount = prDialog.querySelector('[data-github-create-pr-account]')!
    expect(prAccount.querySelector('[data-slot="github-avatar"]')?.getAttribute('data-avatar-size')).toBe('20')
    expect(prAccount.querySelector('img')?.getAttribute('src')).toBe(loadedUrl)
    expect(prAccount.textContent).toContain('@hexagon-dev')
    assertNoExternalHttpsImgSrc(prDialog)

    // Site 4: BotCapabilitiesTab attached connector strip (20px + title)
    const bot: Bot = useAppStore.getState().bots[0]
    const botCapEl = await mountNode(<BotCapabilitiesTab bot={bot} activeWorkspaceScope={null} />)
    await flush()
    const ghBadge = botCapEl.querySelector('[data-bot-connector-badge="github"]')!
    expect(ghBadge.getAttribute('title')).toBe('@hexagon-dev')
    expect(ghBadge.querySelector('[data-slot="github-avatar"]')?.getAttribute('data-avatar-size')).toBe('20')
    expect(ghBadge.querySelector('img')?.getAttribute('src')).toBe(loadedUrl)
    assertNoExternalHttpsImgSrc(botCapEl)

    // Disconnected GitHub connector in Settings reverts to ProviderIcon (no GitHubAvatar)
    const ghConn = useAppStore.getState().connectors.find((c) => c.kind === 'github')!
    await act(async () => {
      await useAppStore.getState().disconnectConnector(ghConn.id, ghConn.rev)
    })
    const disconnectedEl = await mountNode(<ConnectorsMcpSkillsTab mode="connectors" />)
    await flush()
    const disconnectedCard = disconnectedEl.querySelector('[data-connector-card="github"]')!
    expect(disconnectedCard.querySelector('[data-connector-github-avatar]')).toBeNull()
    expect(disconnectedCard.querySelector('[data-provider-icon="github"]')).not.toBeNull()
  })

  it('completes DemoTransport read_avatar round-trip while connected and rejects after disconnect_connector', async () => {
    const demo = new DemoTransport({ streamDelayMs: 0 })
    const list1 = await demo.query({ op: 'list_connectors' })
    expect(list1.op).toBe('connector_list')
    const gh1 = list1.op === 'connector_list' ? list1.connectors.find((c) => c.kind === 'github') : undefined
    expect(gh1?.status).toBe('connected')
    expect(gh1?.account_display).toBe('@hexagon-dev')
    expect(gh1?.avatar_hash).toMatch(/^[0-9a-f]{64}$/)

    // Connected: chunked read_avatar returns valid PNG bytes across <= 32 KiB slices
    let offset = 0
    let done = false
    let firstChunkBin = ''
    let totalBytes = 0
    let chunkCount = 0
    while (!done && chunkCount < 16) {
      const chunk = await demo.query({
        op: 'read_avatar',
        avatar_hash: gh1!.avatar_hash!,
        offset,
        max_bytes: 32_768,
      })
      expect(chunk.op).toBe('avatar_chunk')
      if (chunk.op === 'avatar_chunk') {
        expect(chunk.mime_type).toBe('image/png')
        const bin = atob(chunk.data_base64)
        if (chunkCount === 0) firstChunkBin = bin
        totalBytes += bin.length
        done = chunk.done
        offset = chunk.next_offset ?? totalBytes
      }
      chunkCount += 1
    }
    expect(done).toBe(true)
    expect(totalBytes).toBeGreaterThan(8)
    expect(firstChunkBin.charCodeAt(0)).toBe(0x89)
    expect(firstChunkBin.slice(1, 4)).toBe('PNG')

    // Disconnect: clears avatar_hash & account_display, and read_avatar rejects old hash
    const disc = await demo.command({
      op: 'disconnect_connector',
      connector_id: gh1!.id,
      expected_rev: gh1!.rev,
    })
    expect(disc.op).toBe('connector_disconnected')

    const list2 = await demo.query({ op: 'list_connectors' })
    const gh2 = list2.op === 'connector_list' ? list2.connectors.find((c) => c.kind === 'github') : undefined
    expect(gh2?.status).toBe('disconnected')
    expect(gh2?.account_display).toBeNull()
    expect(gh2?.avatar_hash).toBeNull()

    await expect(
      demo.query({
        op: 'read_avatar',
        avatar_hash: gh1!.avatar_hash!,
        offset: 0,
        max_bytes: 32_768,
      }),
    ).rejects.toMatchObject({ code: 'not_found' })

    // Reconnect: restores avatar_hash and read_avatar succeeds again
    const prep = await demo.command({
      op: 'prepare_connector_auth',
      connector_id: gh1!.id,
      kind: 'github',
      requested_scopes: ['repo'],
      workspace_hint: null,
    })
    expect(prep.op).toBe('connector_auth_prepared')
    if (prep.op === 'connector_auth_prepared') {
      const comp = await demo.command({
        op: 'complete_connector_auth',
        command_id: 'cmd-reconn-gh',
        connector_id: prep.plan.connector_id,
        challenge_id: prep.plan.challenge_id,
        credential_receipt_id: null,
      })
      expect(comp.op).toBe('connector_auth_completed')
      if (comp.op === 'connector_auth_completed') {
        expect(comp.connector.avatar_hash).toBe(DEMO_GITHUB_AVATAR_HASH)
        const reChunk = await demo.query({
          op: 'read_avatar',
          avatar_hash: comp.connector.avatar_hash!,
          offset: 0,
          max_bytes: 32_768,
        })
        expect(reChunk.op).toBe('avatar_chunk')
      }
    }
  })
})
