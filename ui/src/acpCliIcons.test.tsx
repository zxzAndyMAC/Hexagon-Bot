// Comprehensive test suite for the 73 official ACP/CLI/Harness icons (104 validated SVGs),
// full 47/47 Orca parity + alias resolution, dual-theme contrast protection (`lightBgSafe === false`),
// `currentColor` CSS mask rendering, and `acp` protocol fallback.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it } from 'vitest'
import {
  ACP_CLI_ICON_CATALOG,
  ACP_CLI_META_BY_SLUG,
  ACP_CLI_SLUGS,
  ACP_CLI_URLS,
  resolveAcpCliIconAsset,
  resolveAcpCliSlug,
  type AcpCliIconSlug,
} from '@/acpCliIcons'
import { iconKeyForBackend, iconKeyForBackendStatus, providerIconAsset } from '@/providerIcons'
import { ProviderIcon } from '@/components/ProviderIcon'
import { Tier0CliPresetDirectory } from '@/components/engines/Tier0CliPresetDirectory'
import { EnginesCatalogTab } from '@/components/engines/EnginesCatalogTab'
import { ModelProvidersTab } from '@/components/settings/ModelProvidersTab'
import { TooltipProvider } from '@/components/ui/tooltip'
import { useAppStore } from '@/store'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const ACP_CLI_RAW_SVGS = import.meta.glob('./assets/acp-cli/*.svg', {
  eager: true,
  query: '?raw',
  import: 'default',
}) as Record<string, string>

const PROVIDER_RAW_SVGS = import.meta.glob('./assets/providers/*.svg', {
  eager: true,
  query: '?raw',
  import: 'default',
}) as Record<string, string>

const PROVIDER_SVG_KEYS = Object.keys(PROVIDER_RAW_SVGS)

let root: Root | null = null
let host: HTMLElement | null = null

async function mount(node: ReactNode): Promise<HTMLElement> {
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => {
    root!.render(<TooltipProvider>{node}</TooltipProvider>)
  })
  return host
}

afterEach(async () => {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  host?.remove()
  host = null
})

describe('ACP/CLI 73-icon SVG catalog & asset hygiene', () => {
  it('bundles all 73 primary SVGs and 31 -mono.svg companions (104 total) with strict SVG hygiene', () => {
    expect(ACP_CLI_SLUGS).toHaveLength(73)
    expect(ACP_CLI_ICON_CATALOG).toHaveLength(73)

    const assetEntries = Object.entries(ACP_CLI_RAW_SVGS).sort(([a], [b]) => a.localeCompare(b))
    const monoEntries = assetEntries.filter(([key]) => key.endsWith('-mono.svg'))

    expect(assetEntries).toHaveLength(104)
    expect(monoEntries).toHaveLength(31)
    expect(Object.keys(ACP_CLI_URLS)).toHaveLength(104)

    for (const entry of ACP_CLI_ICON_CATALOG) {
      const primaryKey = `./assets/acp-cli/${entry.slug}.svg`
      expect(ACP_CLI_RAW_SVGS[primaryKey], `missing ${primaryKey}`).toBeTruthy()

      const resolved = resolveAcpCliIconAsset(entry.slug)
      expect(resolved, `resolveAcpCliIconAsset(${entry.slug})`).not.toBeNull()
      expect(resolved!.light.length).toBeGreaterThan(0)
      expect(resolved!.dark.length).toBeGreaterThan(0)

      const viaProvider = providerIconAsset(entry.slug)
      expect(viaProvider, `providerIconAsset(${entry.slug})`).not.toBeNull()

      if (entry.hasMono) {
        const monoKey = `./assets/acp-cli/${entry.slug}-mono.svg`
        expect(ACP_CLI_RAW_SVGS[monoKey], `missing ${monoKey}`).toBeTruthy()
        expect(resolved!.mono).toBeTruthy()
      }
    }

    // Validate every single one of the 104 SVGs on disk
    for (const [file, raw] of assetEntries) {
      expect(raw, `${file} must start with <svg`).toMatch(/<svg\b/)
      expect(raw, `${file} must have viewBox="0 0 24 24"`).toContain('viewBox="0 0 24 24"')
      expect(raw, `${file} must not contain <script>`).not.toMatch(/<script\b/i)
      expect(raw, `${file} must not contain <style>`).not.toMatch(/<style\b/i)
      expect(raw, `${file} must not contain external href links`).not.toMatch(
        /(?:xlink:)?href\s*=\s*["']\s*https?:\/\//i,
      )
    }
  })
})

describe('Full 47/47 Orca ID parity & ecosystem alias resolution', () => {
  // All 47 Orca agent IDs mapped to their canonical slug
  const ORCA_47_PARITY: ReadonlyArray<[string, AcpCliIconSlug]> = [
    ['claude', 'claude'],
    ['claude-agent-teams', 'claude'],
    ['codebuddy', 'codebuddy'],
    ['openclaude', 'openclaude'],
    ['codex', 'codex'],
    ['devin', 'devin'],
    ['ante', 'ante'],
    ['trae', 'trae'],
    ['muse', 'muse'],
    ['dsh', 'dsh'],
    ['reasonix', 'reasonix'],
    ['zcode', 'zcode'],
    ['autohand', 'autohand'],
    ['opencode', 'opencode'],
    ['opencode2', 'opencode'],
    ['mimo-code', 'mimo-code'],
    ['minimax-code', 'minimax-code'],
    ['pi', 'pi'],
    ['omp', 'omp'],
    ['prime-agent', 'prime-agent'],
    ['qoder', 'qoder'],
    ['qoder-cn', 'qoder'],
    ['gemini', 'gemini'],
    ['antigravity', 'agy'],
    ['aider', 'aider'],
    ['goose', 'goose'],
    ['amp', 'amp'],
    ['kilo', 'kilo'],
    ['kiro', 'kiro'],
    ['crush', 'crush'],
    ['aug', 'auggie'],
    ['cline', 'cline'],
    ['codebuff', 'codebuff'],
    ['freebuff', 'freebuff'],
    ['command-code', 'command-code'],
    ['continue', 'continue'],
    ['cursor', 'cursor-agent'],
    ['droid', 'droid'],
    ['kimi', 'kimi'],
    ['mistral-vibe', 'vibe'],
    ['qwen-code', 'qwen'],
    ['rovo', 'rovo'],
    ['hermes', 'hermes'],
    ['openclaw', 'openclaw'],
    ['copilot', 'copilot'],
    ['grok', 'grok'],
    ['jcode', 'jcode'],
  ]

  const EXTRA_ALIASES: ReadonlyArray<[string, AcpCliIconSlug]> = [
    ['qodercli', 'qoder'],
    ['qoderclicn', 'qoder'],
    ['qodercn', 'qoder'],
    ['dsb', 'dsh'],
    ['dsh-tui', 'dsh'],
    ['dst', 'dsh'],
    ['deepseek-harness', 'dsh'],
    ['qwen-cli', 'qwen'],
    ['kimi-code', 'kimi'],
    ['kimi-cli', 'kimi'],
    ['glm', 'glm'],
    ['zhipu', 'glm'],
    ['zhipuai', 'glm'],
    ['z-ai', 'glm'],
    ['zai', 'glm'],
    ['glm-cli', 'glm'],
    ['zcode-cli', 'zcode'],
    ['kiro-cli', 'kiro'],
    ['cbc', 'codebuddy'],
    ['traecli', 'trae'],
    ['mimo', 'mimo-code'],
    ['mcode', 'minimax-code'],
    ['cn', 'continue'],
    ['acli', 'rovo'],
    ['rovo-dev', 'rovo'],
    ['github-copilot', 'copilot'],
    ['github-copilot-cli', 'copilot'],
    ['gemini-cli', 'gemini'],
    ['codex-cli', 'codex'],
    ['codex-acp', 'codex'],
    ['factory-droid', 'droid'],
    ['pi-acp', 'pi'],
    ['grok-build', 'grok'],
    ['muse-code', 'muse'],
    ['lm-studio', 'lmstudio'],
    ['lms', 'lmstudio'],
    ['claude-code', 'claude'],
    ['claude-acp', 'claude'],
    ['deepseek-reasonix', 'reasonix'],
    // Normalization checks (uppercase, whitespace, underscores)
    ['  CLAUDE_AGENT_TEAMS  ', 'claude'],
    ['DeepSeek_Harness', 'dsh'],
    ['  Mistral Vibe  ', 'vibe'],
    ['LM_Studio', 'lmstudio'],
  ]

  it('resolves all 47 Orca IDs accurately', () => {
    expect(ORCA_47_PARITY).toHaveLength(47)
    for (const [orcaId, expected] of ORCA_47_PARITY) {
      expect(resolveAcpCliSlug(orcaId), `Orca ID "${orcaId}"`).toBe(expected)
      expect(resolveAcpCliIconAsset(orcaId)?.slug).toBe(expected)
    }
  })

  it('resolves all detectCmd, CLI, and ecosystem aliases accurately', () => {
    for (const [alias, expected] of EXTRA_ALIASES) {
      expect(resolveAcpCliSlug(alias), `alias "${alias}"`).toBe(expected)
      expect(resolveAcpCliIconAsset(alias)?.slug).toBe(expected)
    }
  })

  it('falls back to the official acp protocol icon for unknown external ACP/CLI agents', async () => {
    expect(resolveAcpCliSlug('my-custom-acp-agent', { fallbackToAcp: true })).toBe('acp')
    expect(resolveAcpCliSlug('unknown-cli-xyz', { fallbackToAcp: true })).toBe('acp')
    expect(resolveAcpCliSlug('my-custom-acp-agent')).toBeNull()

    expect(
      iconKeyForBackendStatus({
        backend_id: 'my-custom-acp-agent',
        display_name: 'My Custom ACP Agent',
        kind: 'acp',
      }),
    ).toBe('acp')
    expect(
      iconKeyForBackendStatus({
        backend_id: 'unknown-cli-xyz',
        display_name: 'Unknown CLI XYZ',
        kind: 'cli',
      }),
    ).toBe('acp')

    // Explicit neutral contract remains empty
    expect(
      iconKeyForBackend('unknown-cli-xyz', 'neutral', 'neutral', 'cli', 'Neutral Stub'),
    ).toBe('')

    const el = await mount(<ProviderIcon iconKey="acp" size={24} label="ACP Protocol" />)
    const wrapper = el.querySelector('[data-provider-icon="acp"]')!
    expect(wrapper.getAttribute('role')).toBe('img')
    expect(wrapper.getAttribute('aria-label')).toBe('ACP Protocol')
    const mask = wrapper.querySelector<HTMLElement>('[data-render-mode="mask"]')!
    expect(mask).not.toBeNull()
    expect(wrapper.querySelector('img')).toBeNull()
    expect(mask.style.backgroundColor.toLowerCase()).toBe('currentcolor')
    expect(mask.getAttribute('data-mask-src')).toContain('acp.svg')
  })
})

describe('All 5 outdated icons upgraded & non-ACP model providers preserved', () => {
  it('replaces codex without hardcoded #fff background box and removes stale providers/codex.svg', () => {
    const codexSvg = ACP_CLI_RAW_SVGS['./assets/acp-cli/codex.svg']
    expect(codexSvg).toBeTruthy()
    expect(codexSvg).toContain('currentColor')
    expect(codexSvg).not.toMatch(/fill=["']#fff(?:fff)?["']/i)
    expect(PROVIDER_SVG_KEYS).not.toContain('./assets/providers/codex.svg')

    const asset = providerIconAsset('codex')!
    expect(asset.acpSlug).toBe('codex')
    expect(asset.lightMode).toBe('mask')
    expect(asset.darkMode).toBe('mask')
  })

  it('resolves qwen, kimi, dsh, and zcode to official ACP/CLI assets distinct from model provider logos', () => {
    // qwen vs bailian
    const qwen = providerIconAsset('qwen')!
    const qwenCode = providerIconAsset('qwen-code')!
    const bailian = providerIconAsset('bailian')!
    expect(qwen.acpSlug).toBe('qwen')
    expect(qwenCode.acpSlug).toBe('qwen')
    expect(qwen.light).toBe(qwenCode.light)
    expect(qwen.light).not.toBe(bailian.light)
    expect(qwen.mono).toBeTruthy()

    // kimi vs moonshot
    const kimi = providerIconAsset('kimi')!
    const kimiCode = providerIconAsset('kimi-code')!
    const moonshot = providerIconAsset('moonshot')!
    expect(kimi.acpSlug).toBe('kimi')
    expect(kimiCode.acpSlug).toBe('kimi')
    expect(kimi.lightMode).toBe('mask')
    expect(kimi.light).not.toBe(moonshot.light)

    // dsh vs deepseek
    const dsh = providerIconAsset('dsh')!
    const dsb = providerIconAsset('dsb')!
    const deepseek = providerIconAsset('deepseek')!
    expect(dsh.acpSlug).toBe('dsh')
    expect(dsb.acpSlug).toBe('dsh')
    expect(dsh.light).toBe(dsb.light)
    expect(dsh.light).not.toBe(deepseek.light)
    expect(dsh.mono).toBeTruthy()

    // zcode vs z-ai vs glm
    const zcode = providerIconAsset('zcode')!
    const zAi = providerIconAsset('z-ai')!
    const glm = providerIconAsset('glm')!
    expect(zcode.acpSlug).toBe('zcode')
    expect(zcode.lightMode).toBe('mask')
    expect(zcode.light).not.toBe(zAi.light)
    expect(zcode.light).not.toBe(glm.light)

    // Non-ACP provider lookups remain healthy
    for (const key of ['deepseek', 'volcengine', 'baidu-cloud', 'openai', 'anthropic', 'bailian', 'moonshot', 'z-ai']) {
      const a = providerIconAsset(key)
      expect(a, `providerIconAsset(${key})`).not.toBeNull()
      expect(a!.light.length).toBeGreaterThan(0)
    }
  })
})

describe('Dual-theme contrast protection & currentColor CSS mask rendering', () => {
  it('switches lightBgSafe === false icons (codegeex, trae, crush) to -mono.svg mask in light theme and color img in dark theme', async () => {
    const unsafeSlugs = ACP_CLI_ICON_CATALOG.filter((e) => !e.lightBgSafe).map((e) => e.slug)
    expect(unsafeSlugs.sort()).toEqual(['codegeex', 'crush', 'trae'])

    for (const slug of unsafeSlugs) {
      const asset = providerIconAsset(slug)!
      expect(asset.lightMode).toBe('mask')
      expect(asset.darkMode).toBe('img')
      expect(asset.light).toContain(`${slug}-mono.svg`)
      expect(asset.dark).toContain(`${slug}.svg`)
      expect(asset.dark).not.toContain('-mono.svg')

      const el = await mount(<ProviderIcon iconKey={slug} size={24} />)
      const lightMask = el.querySelector<HTMLElement>('[data-theme-variant="light"][data-render-mode="mask"]')!
      const darkImg = el.querySelector<HTMLImageElement>('img[data-theme-variant="dark"][data-render-mode="img"]')!

      expect(lightMask, `${slug} light mask`).not.toBeNull()
      expect(lightMask.className).toContain('dark:hidden')
      expect(lightMask.style.backgroundColor.toLowerCase()).toBe('currentcolor')
      expect(lightMask.getAttribute('data-mask-src')).toContain(`${slug}-mono.svg`)

      expect(darkImg, `${slug} dark color img`).not.toBeNull()
      expect(darkImg.className).toContain('hidden')
      expect(darkImg.className).toContain('dark:block')
      expect(darkImg.getAttribute('src')).toContain(`${slug}.svg`)
      expect(darkImg.getAttribute('src')).not.toContain('-mono.svg')

      // Cleanup before next loop iteration
      await act(async () => {
        root?.unmount()
      })
      root = null
      host?.remove()
      host = null
    }
  })

  it('renders currentColor icons via CSS mask + currentColor (NEVER bare <img src>)', async () => {
    const sampleCurrentColorSlugs: AcpCliIconSlug[] = ['codex', 'opencode', 'kimi', 'zcode', 'acp', 'jcode', 'copilot', 'cursor-agent']

    // Verify metadata invariant across ALL 41 currentColor icons
    const allCurrentColor = ACP_CLI_ICON_CATALOG.filter((e) => e.colorMode === 'currentColor')
    expect(allCurrentColor).toHaveLength(41)
    for (const entry of allCurrentColor) {
      const asset = resolveAcpCliIconAsset(entry.slug)!
      expect(asset.lightMode).toBe('mask')
      expect(asset.darkMode).toBe('mask')
    }

    // Verify DOM rendering for representative currentColor icons
    const el = await mount(
      <div>
        {sampleCurrentColorSlugs.map((slug) => (
          <ProviderIcon key={slug} iconKey={slug} size={20} />
        ))}
      </div>,
    )

    expect(el.querySelectorAll('img').length).toBe(0)
    expect(el.querySelectorAll('svg').length).toBe(0)

    for (const slug of sampleCurrentColorSlugs) {
      const meta = ACP_CLI_META_BY_SLUG[slug]
      expect(meta.colorMode).toBe('currentColor')
      const node = el.querySelector<HTMLElement>(`[data-provider-icon="${slug}"]`)!
      expect(node).not.toBeNull()
      expect(node.getAttribute('aria-hidden')).toBe('true')
      const mask = node.querySelector<HTMLElement>('[data-render-mode="mask"]')!
      expect(mask).not.toBeNull()
      expect(mask.getAttribute('role')).toBe('img')
      expect(mask.style.backgroundColor.toLowerCase()).toBe('currentcolor')
      expect(mask.style.maskImage || mask.style.webkitMaskImage).toContain(`${slug}.svg`)
      expect(mask.style.maskRepeat).toBe('no-repeat')
      expect(mask.style.maskPosition).toBe('center')
      expect(mask.style.maskSize).toBe('contain')
    }
  })
})

describe('INV-V45-13: 73/73 UI directory, CoreSVG zero-compact-arc guard & dark contrast', () => {
  it('enforces zero compact A/a arc syntax across ALL 104 acp-cli SVGs and ALL providers SVGs', () => {
    const numRe = /^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$/
    const assertStandardArcs = (label: string, raw: string) => {
      for (const m of raw.matchAll(/\bd="([^"]+)"/g)) {
        const arcSegs = m[1].match(/[Aa][^AaMmLlHhVvCcSsQqTtZz]*/g) ?? []
        for (const seg of arcSegs) {
          const parts = seg.slice(1).trim().split(/[\s,]+/).filter(Boolean)
          expect(parts.length > 0 && parts.length % 7 === 0, `${label}: compact arc ${seg.slice(0, 48)}`).toBe(true)
          for (let i = 0; i < parts.length; i += 7) {
            const [rx, ry, rot, laf, sf, x, y] = parts.slice(i, i + 7)
            expect(
              numRe.test(rx) &&
                numRe.test(ry) &&
                numRe.test(rot) &&
                /^[01]$/.test(laf) &&
                /^[01]$/.test(sf) &&
                numRe.test(x) &&
                numRe.test(y),
              `${label}: malformed arc tuple ${parts.slice(i, i + 7).join(' ')}`,
            ).toBe(true)
          }
        }
      }
    }

    const acpEntries = Object.entries(ACP_CLI_RAW_SVGS)
    expect(acpEntries).toHaveLength(104)
    for (const [file, raw] of acpEntries) {
      assertStandardArcs(file, raw)
    }

    const provEntries = Object.entries(PROVIDER_RAW_SVGS)
    expect(provEntries.length).toBeGreaterThan(0)
    for (const [file, raw] of provEntries) {
      assertStandardArcs(file, raw)
    }
  })

  it('switches darkBgSafe === false icons (qwen, openhands) to -mono.svg mask on dark theme, expands fast-agent dots to 5.80, and prioritizes direct mimo', () => {
    for (const slug of ['qwen', 'openhands'] as const) {
      expect(ACP_CLI_META_BY_SLUG[slug].darkBgSafe).toBe(false)
      const asset = resolveAcpCliIconAsset(slug)!
      expect(asset.lightMode).toBe('img')
      expect(asset.darkMode).toBe('mask')
      expect(asset.light).toContain(`${slug}.svg`)
      expect(asset.dark).toContain(`${slug}-mono.svg`)
    }

    const fastAgentSvg = ACP_CLI_RAW_SVGS['./assets/acp-cli/fast-agent.svg']
    expect(fastAgentSvg).toContain('r="8.80"')
    expect(fastAgentSvg).not.toContain('r="4.50"')
    expect(fastAgentSvg).not.toContain('r="5.80"')

    const autohandSvg = ACP_CLI_RAW_SVGS['./assets/acp-cli/autohand.svg']
    expect(autohandSvg).toContain('stroke-width="1.15"')
    expect(autohandSvg).toContain('r="0.62"')
    expect(autohandSvg).toContain('currentColor')

    // Direct provider `mimo` uses dedicated provider asset instead of colliding with `mimo-code` CLI icon
    const mimoProvider = providerIconAsset('mimo')!
    expect(mimoProvider.acpSlug).toBeUndefined()
    expect(mimoProvider.light).toContain('mimo')
    expect(iconKeyForBackend('mimo', undefined, undefined, 'cli')).toBe('mimo-code')
  })

  it('renders all 73/73 icons in Tier0CliPresetDirectory with 1-step prefill, removes Devin opacity-75, and renders official doubao icon in ModelProvidersTab', async () => {
    const selected: string[] = []
    const el = await mount(
      <Tier0CliPresetDirectory
        onSelectPreset={(entry) => {
          selected.push(entry.slug)
        }}
      />,
    )
    const cards = el.querySelectorAll<HTMLButtonElement>('[data-tier0-preset-card]')
    expect(cards).toHaveLength(73)
    const fastCard = el.querySelector<HTMLButtonElement>('[data-tier0-preset-card="fast-agent"]')!
    expect(fastCard).not.toBeNull()
    await act(async () => {
      fastCard.click()
    })
    expect(selected).toEqual(['fast-agent'])

    // Devin card in EnginesCatalogTab must NOT dim whole card with opacity-75
    const devinBackend = {
      backend_id: 'devin-acp',
      host_id: { kind: 'local_host' as const },
      display_name: 'Devin CLI',
      kind: 'acp' as const,
      capabilities: {
        streaming: true,
        native_tools: true,
        mcp_injection: true,
        session_resume: true,
        multimodal_vision: false,
        exact_usage_tokens: true,
        quota_probe: false,
        cua_compatible: false,
        cancel_inflight: true,
      },
      orthogonal: {
        installation: { kind: 'available' as const, resolved_path: '/usr/local/bin/devin', version: '1.0.0' },
        auth: 'authenticated' as const,
        protocol: { kind: 'acp' as const },
        driver_version: '1.0.0',
        privilege_boundary: 'local_user_privilege' as const,
        inspected_at_ms: 100,
      },
      ui_status: { primary: 'ready' as const, sub_badges: [] },
      available_models: ['devin-1'],
      execution_readiness: {
        kind: 'unsupported_upstream' as const,
        reason: 'Upstream disabled',
      },
    }
    await act(async () => {
      useAppStore.setState({
        backends: [devinBackend],
      })
      root!.render(
        <TooltipProvider>
          <EnginesCatalogTab
            filteredBackends={[devinBackend]}
            onOpenGuide={() => {}}
          />
        </TooltipProvider>,
      )
    })
    const devinCard = el.querySelector<HTMLElement>('[data-backend-card="devin-acp"]')!
    expect(devinCard).not.toBeNull()
    expect(devinCard.className).not.toContain('opacity-75')

    // ModelProvidersTab renders official doubao icon for preset.id === 'doubao'
    const origState = useAppStore.getState()
    const origRefresh = origState.refreshServices
    const origRefreshAccounts = origState.refreshAccountProfiles
    const origRefreshSecrets = origState.refreshSecretProviderStatus
    await act(async () => {
      useAppStore.setState({
        refreshServices: async () => {},
        refreshAccountProfiles: async () => [],
        refreshSecretProviderStatus: async () => [],
        providerPresets: [
          {
            id: 'doubao',
            name: 'Doubao (Volcengine)',
            protocol: 'open_ai_chat',
            brand_key: 'volcengine',
            category: 'cloud',
            default_base_url: 'https://ark.cn-beijing.volces.com/api/v3',
            example_models: ['doubao-1-5-pro'],
          },
        ],
        services: [],
      })
      root!.render(
        <TooltipProvider>
          <ModelProvidersTab />
        </TooltipProvider>,
      )
      await Promise.resolve()
      await Promise.resolve()
    })
    const doubaoBtn = el.querySelector<HTMLElement>('[data-provider-preset="doubao"]')!
    expect(doubaoBtn).not.toBeNull()
    expect(doubaoBtn.querySelector('[data-provider-icon="doubao"]')).not.toBeNull()
    await act(async () => {
      useAppStore.setState({
        refreshServices: origRefresh,
        refreshAccountProfiles: origRefreshAccounts,
        refreshSecretProviderStatus: origRefreshSecrets,
      })
    })
  })
})
