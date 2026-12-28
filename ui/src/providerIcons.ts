// Provider & brand icon lookup (components A13b + D32 authentic official brand SVGs + D57 73-icon ACP/CLI registry).
// Unified single source of truth combining `./assets/acp-cli/` (73 official ACP/CLI/Harness icons, 104 SVGs)
// and `./assets/providers/` (direct LLM & external connector brand SVGs).
import type { AgentBackendStatus, BackendKind } from '@hexagon/protocol-ts'
import {
  ACP_CLI_ALIASES,
  ACP_CLI_SLUGS,
  ACP_CLI_URLS,
  normalizeAcpCliToken,
  resolveAcpCliIconAsset,
  resolveAcpCliSlug,
  type AcpCliIconSlug,
  type AcpCliRenderMode,
} from './acpCliIcons'

export type ProviderIconRenderMode = AcpCliRenderMode

export type ProviderIconAsset = {
  light: string
  dark: string
  lightMode?: ProviderIconRenderMode
  darkMode?: ProviderIconRenderMode
  mono?: string | null
  acpSlug?: AcpCliIconSlug
}

const PROVIDER_DIR = './assets/providers/'

const PROVIDER_URLS = import.meta.glob('./assets/providers/*.svg', {
  eager: true,
  query: '?url',
  import: 'default',
}) as Record<string, string>

const DEFAULT_URLS: Record<string, string> = {
  ...PROVIDER_URLS,
  ...ACP_CLI_URLS,
}

/**
 * Direct-LLM / cloud-provider keys that retain their dedicated `./assets/providers/` model/cloud
 * brand logos when looked up directly (keeping e.g. `deepseek`, `z-ai`, `bailian`, `moonshot`,
 * `volcengine`, `baidu-cloud`, and direct-LLM `claude`/`gemini` distinct from CLI harness icons).
 */
const DIRECT_PROVIDER_PRIORITY_KEYS = new Set<string>([
  'claude',
  'gemini',
  'deepseek',
  'z-ai',
  'z_ai',
  'bailian',
  'dashscope',
  'moonshot',
  'volcengine',
  'baidu',
  'baidu-cloud',
  'minimax',
  'mimo',
])

/** Explicit non-ACP provider & connector aliases mapping onto `./assets/providers/` stems. */
const PROVIDER_ALIASES: Record<string, string> = {
  dashscope: 'bailian',
  bailian: 'bailian',
  claude: 'claude',
  anthropic: 'anthropic',
  openai: 'openai',
  chatgpt: 'openai',
  gemini: 'gemini',
  google: 'google',
  'google-workspace': 'google',
  deepseek: 'deepseek',
  'deepseek-cli': 'deepseek',
  openrouter: 'openrouter',
  volcengine: 'volcengine',
  moonshot: 'moonshot',
  minimax: 'minimax',
  modelscope: 'modelscope',
  groq: 'groq',
  mistral: 'mistral',
  nvidia: 'nvidia',
  bedrock: 'aws-bedrock',
  'aws-bedrock': 'aws-bedrock',
  vertexai: 'vertexai',
  xai: 'grok',
  siliconflow: 'silicon',
  silicon: 'silicon',
  github: 'github',
  slack: 'slack',
  linear: 'linear',
  notion: 'notion',
  figma: 'figma',
  lark: 'lark',
  feishu: 'lark',
  mcp: 'mcp',
  composio: 'composio',
  perplexity: 'perplexity',
  together: 'together',
  fireworks: 'fireworks',
  huggingface: 'huggingface',
  azureai: 'azureai',
  litellm: 'litellm',
  vercel: 'vercel',
  voyage: 'voyage',
  cerebras: 'cerebras',
  step: 'step',
  stepfun: 'step',
  baichuan: 'baichuan',
  z_ai: 'z-ai',
  'z-ai': 'z-ai',
  jina: 'jina',
  poe: 'poe',
  comfyui: 'comfyui',
  intel: 'intel',
  '302ai': '302ai',
  aihubmix: 'aihubmix',
  baidu: 'baidu-cloud',
  'baidu-cloud': 'baidu-cloud',
  'tencent-cloud': 'tencent-cloud-ti',
  'tencent-cloud-ti': 'tencent-cloud-ti',
  newapi: 'newapi',
  gpustack: 'gpustack',
  omlx: 'omlx',
  longcat: 'longcat',
  ppio: 'ppio',
  qiniu: 'qiniu',
  sophnet: 'sophnet',
  tokendance: 'tokendance',
}

/**
 * Curated prefix/token lookup table used when inferring an icon key from a backend ID or display name.
 * Ultra-short ambiguous tokens (length <= 2 like `cn`, `pi`) are matched only as exact keys via
 * `resolveAvailableKey`, never as fuzzy tokens inside arbitrary display names.
 */
const KNOWN_BACKEND_ICON_KEYS: Record<string, string> = (() => {
  const map: Record<string, string> = {
    'claude-code': 'claude-code',
    'claude-cli': 'claude-code',
    'claude-acp': 'claude-code',
    'claude-agent-teams': 'claude-code',
    claude: 'claude',
    anthropic: 'anthropic',
    'codex-cli': 'codex',
    'codex-acp': 'codex',
    codex: 'codex',
    openai: 'openai',
    'antigravity-acp': 'antigravity',
    antigravity: 'antigravity',
    'agy-acp': 'antigravity',
    agy: 'antigravity',
    'gemini-cli': 'gemini-cli',
    'gemini-acp': 'gemini-cli',
    gemini: 'gemini',
    google: 'google',
    'deepseek-harness': 'dsh',
    'deepseek-build': 'dsh',
    'deepseek-reasonix': 'reasonix',
    'deepseek-cli': 'deepseek',
    deepseek: 'deepseek',
    openrouter: 'openrouter',
    ollama: 'ollama',
    lmstudio: 'lmstudio',
    'lm-studio': 'lmstudio',
    'opencode-cli': 'opencode',
    'opencode-acp': 'opencode',
    opencode2: 'opencode',
    opencode: 'opencode',
    'cursor-acp': 'cursor-agent',
    'cursor-cli': 'cursor-agent',
    'cursor-agent': 'cursor-agent',
    cursor: 'cursor-agent',
    'devin-acp': 'devin',
    'devin-cli': 'devin',
    devin: 'devin',
    'github-copilot-cli': 'copilot',
    'github-copilot': 'copilot',
    copilot: 'copilot',
    github: 'github',
    figma: 'figma',
    lark: 'lark',
    feishu: 'lark',
    linear: 'linear',
    notion: 'notion',
    slack: 'slack',
    mcp: 'mcp',
    composio: 'composio',
    mistral: 'mistral',
    groq: 'groq',
    grok: 'grok',
    xai: 'grok',
    minimax: 'minimax',
    moonshot: 'moonshot',
    'kimi-code': 'kimi',
    'kimi-cli': 'kimi',
    kimi: 'kimi',
    bailian: 'bailian',
    dashscope: 'bailian',
    'qwen-code': 'qwen',
    'qwen-cli': 'qwen',
    qwen: 'qwen',
    zhipu: 'glm',
    zhipuai: 'glm',
    glm: 'glm',
    'z-ai': 'z-ai',
    volcengine: 'volcengine',
    silicon: 'silicon',
    siliconflow: 'silicon',
    vertexai: 'vertexai',
    bedrock: 'aws-bedrock',
    'aws-bedrock': 'aws-bedrock',
    azureai: 'azureai',
    litellm: 'litellm',
    huggingface: 'huggingface',
    perplexity: 'perplexity',
    together: 'together',
    fireworks: 'fireworks',
    nvidia: 'nvidia',
    vercel: 'vercel',
    cerebras: 'cerebras',
  }

  for (const slug of ACP_CLI_SLUGS) {
    if (slug.length > 2 && !(slug in map)) {
      map[slug] = slug
    }
  }
  for (const [alias, target] of Object.entries(ACP_CLI_ALIASES)) {
    if (alias.length > 2 && !(alias in map)) {
      map[alias] = target
    }
  }
  return map
})()

const KNOWN_BACKEND_ENTRIES: [string, string][] = Object.entries(KNOWN_BACKEND_ICON_KEYS).sort(
  (a, b) => b[0].length - a[0].length,
)

function isNeutralKey(value: string | null | undefined): boolean {
  return value?.trim().toLowerCase() === 'neutral'
}

function isCliOrAcpKind(kind: BackendKind | string | null | undefined): boolean {
  return kind === 'cli' || kind === 'acp'
}

function resolveProviderOnlyAsset(key: string, urls: Record<string, string>): ProviderIconAsset | null {
  const normalized = PROVIDER_ALIASES[key] ?? key
  const at = (file: string): string | undefined => urls[`${PROVIDER_DIR}${file}.svg`]
  const darkOnly = at(`${normalized}-dark`)
  const light = at(`${normalized}-light`) ?? at(normalized) ?? darkOnly
  return light ? { light, dark: darkOnly ?? light, lightMode: 'img', darkMode: 'img' } : null
}

/** Resolve `iconKey` -> light/dark asset URLs and render modes; `urls` is injectable for unit tests. */
export function providerIconAsset(iconKey: string, urls: Record<string, string> = DEFAULT_URLS): ProviderIconAsset | null {
  if (!iconKey) return null
  const lower = iconKey.trim().toLowerCase()
  if (!lower || lower === 'neutral') return null

  // 1. Preserve dedicated direct-LLM / cloud-provider model icons (e.g. deepseek, z-ai, bailian, moonshot,
  //    volcengine, baidu-cloud, and direct-LLM claude/gemini) before consulting the ACP/CLI pack.
  if (DIRECT_PROVIDER_PRIORITY_KEYS.has(lower)) {
    const direct = resolveProviderOnlyAsset(lower, urls)
    if (direct) return direct
  }

  // 2. Resolve against the authoritative 73-icon ACP/CLI registry (supports all slugs + aliases,
  //    automatic currentColor CSS mask mode, and lightBgSafe === false -> -mono.svg switching).
  const acpResolved = resolveAcpCliIconAsset(lower, { urls })
  if (acpResolved) {
    return {
      light: acpResolved.light,
      dark: acpResolved.dark,
      lightMode: acpResolved.lightMode,
      darkMode: acpResolved.darkMode,
      mono: acpResolved.mono,
      acpSlug: acpResolved.slug,
    }
  }

  // 3. Fallback to non-ACP bundled provider/connector SVGs in `./assets/providers/`.
  return resolveProviderOnlyAsset(lower, urls)
}

function resolveAvailableKey(
  raw: string | null | undefined,
  kind: BackendKind | string | null | undefined,
  urls: Record<string, string>,
): string {
  if (!raw) return ''
  const trimmed = raw.trim().toLowerCase()
  if (!trimmed || trimmed === 'neutral') return ''

  // Direct-LLM / cloud-provider priority keys stay distinct unless upgraded by CLI/ACP kind below.
  if (DIRECT_PROVIDER_PRIORITY_KEYS.has(trimmed)) {
    if (isCliOrAcpKind(kind)) {
      if (trimmed === 'claude' && providerIconAsset('claude-code', urls)) {
        return 'claude-code'
      }
      if (trimmed === 'gemini' && providerIconAsset('gemini-cli', urls)) {
        return 'gemini-cli'
      }
      if ((trimmed === 'z-ai' || trimmed === 'z_ai') && providerIconAsset('glm', urls)) {
        return 'glm'
      }
      if (trimmed === 'mimo' && providerIconAsset('mimo-code', urls)) {
        return 'mimo-code'
      }
    }
    const providerKey = PROVIDER_ALIASES[trimmed] ?? trimmed
    return providerIconAsset(providerKey, urls) ? providerKey : ''
  }

  // Preserve Hexagon's canonical key names expected by existing UI/tests for built-in CLI/ACP engines.
  const normalized = normalizeAcpCliToken(trimmed)
  if (normalized === 'claude-code' || normalized === 'claude-cli' || normalized === 'claude-acp' || normalized === 'claude-agent-teams') {
    return providerIconAsset('claude-code', urls) ? 'claude-code' : ''
  }
  if (normalized === 'gemini-cli' || normalized === 'gemini-acp') {
    return providerIconAsset('gemini-cli', urls) ? 'gemini-cli' : ''
  }
  if (normalized === 'antigravity' || normalized === 'antigravity-acp' || normalized === 'agy' || normalized === 'agy-acp') {
    return providerIconAsset('antigravity', urls) ? 'antigravity' : ''
  }

  // Resolve any of the 73 ACP/CLI slugs or aliases.
  const acpSlug = resolveAcpCliSlug(trimmed)
  if (acpSlug && providerIconAsset(acpSlug, urls)) {
    return acpSlug
  }

  // Resolve non-ACP provider/connector alias.
  const providerKey = PROVIDER_ALIASES[trimmed] ?? trimmed
  return providerIconAsset(providerKey, urls) ? providerKey : ''
}

function matchKnownBackendText(
  text: string | null | undefined,
  kind: BackendKind | string | null | undefined,
  urls: Record<string, string>,
): string {
  if (!text) return ''
  const lower = text.trim().toLowerCase()
  if (!lower) return ''
  const direct = resolveAvailableKey(lower, kind, urls)
  if (direct) return direct

  const hyphenated = lower.replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '')
  for (const [prefix, key] of KNOWN_BACKEND_ENTRIES) {
    if (
      lower === prefix ||
      lower.startsWith(`${prefix}-`) ||
      lower.startsWith(`${prefix}_`) ||
      lower.includes(`:${prefix}`) ||
      hyphenated === prefix ||
      hyphenated.startsWith(`${prefix}-`) ||
      hyphenated.endsWith(`-${prefix}`) ||
      hyphenated.includes(`-${prefix}-`)
    ) {
      const resolved = resolveAvailableKey(key, kind, urls)
      if (resolved) return resolved
    }
  }
  return ''
}

/**
 * Resolve an explicit backend identifier (and optional product_icon_key / brand_key / kind / display_name)
 * to a bundled icon key. Unknown external ACP/CLI backends fall back to the official `'acp'` protocol icon.
 */
export function iconKeyForBackend(
  backendId: string | undefined,
  productIconKey?: string | null,
  brandKey?: string | null,
  kind?: BackendKind | string | null,
  displayName?: string | null,
  urls: Record<string, string> = DEFAULT_URLS,
): string {
  if (isNeutralKey(productIconKey) && isNeutralKey(brandKey)) {
    return ''
  }
  const fromProduct = resolveAvailableKey(productIconKey, kind, urls)
  if (fromProduct) return fromProduct

  const fromBrand = resolveAvailableKey(brandKey, kind, urls)
  if (fromBrand) return fromBrand

  const fromId = matchKnownBackendText(backendId, kind, urls)
  if (fromId) return fromId

  if (!isNeutralKey(productIconKey) && !isNeutralKey(brandKey)) {
    const fromDisplay = matchKnownBackendText(displayName, kind, urls)
    if (fromDisplay) return fromDisplay
  }

  // Unknown external ACP / CLI engines & Tier 0 custom CLI manifests fall back cleanly to `acp`.
  if (isCliOrAcpKind(kind) && !isNeutralKey(productIconKey) && !isNeutralKey(brandKey)) {
    if (providerIconAsset('acp', urls)) {
      return 'acp'
    }
  }
  return ''
}

/** Resolve a backend status object (supporting daemon UUIDv7 backend_id via product_icon_key / brand_key / kind / display_name). */
export function iconKeyForBackendStatus(
  backend:
    | (Pick<AgentBackendStatus, 'backend_id'> &
        Partial<Pick<AgentBackendStatus, 'display_name' | 'kind' | 'product_icon_key' | 'brand_key'>>)
    | null
    | undefined,
  urls: Record<string, string> = DEFAULT_URLS,
): string {
  if (!backend) return ''
  return iconKeyForBackend(
    backend.backend_id,
    backend.product_icon_key,
    backend.brand_key,
    backend.kind,
    backend.display_name,
    urls,
  )
}
