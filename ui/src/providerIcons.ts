// Provider & brand icon lookup (components A13b + D32 authentic official brand SVGs).
// Bundled SVG assets live under `./assets/providers/`. Missing keys fall back to neutral `cpu`/`plug` icon.
import type { AgentBackendStatus, BackendKind } from '@hexagon/protocol-ts'

export type ProviderIconAsset = { light: string; dark: string }

const DIR = './assets/providers/'

const URLS = import.meta.glob('./assets/providers/*.svg', {
  eager: true,
  query: '?url',
  import: 'default',
}) as Record<string, string>

/** Explicit brand key aliases covering CLI/ACP agents, direct LLM providers, and external connectors. */
const BRAND_ALIASES: Record<string, string> = {
  dashscope: 'bailian',
  qwen: 'bailian',
  'qwen-code': 'bailian',
  'qwen-cli': 'bailian',
  bailian: 'bailian',
  'claude-code': 'claude-code',
  'claude-cli': 'claude-code',
  claude: 'claude',
  anthropic: 'anthropic',
  codex: 'codex',
  'codex-cli': 'codex',
  'codex-acp': 'codex',
  openai: 'openai',
  chatgpt: 'openai',
  antigravity: 'antigravity',
  'antigravity-acp': 'antigravity',
  agy: 'antigravity',
  'agy-acp': 'antigravity',
  'gemini-cli': 'gemini-cli',
  gemini: 'gemini',
  google: 'google',
  'google-workspace': 'google',
  opencode: 'opencode',
  'opencode-cli': 'opencode',
  'opencode-acp': 'opencode',
  devin: 'devin',
  'devin-acp': 'devin',
  'devin-cli': 'devin',
  cursor: 'cursor',
  'cursor-acp': 'cursor',
  'cursor-cli': 'cursor',
  deepseek: 'deepseek',
  'deepseek-cli': 'deepseek',
  openrouter: 'openrouter',
  zhipu: 'zhipu',
  glm: 'zhipu',
  volcengine: 'volcengine',
  moonshot: 'moonshot',
  kimi: 'moonshot',
  'kimi-cli': 'moonshot',
  'kimi-code': 'moonshot',
  minimax: 'minimax',
  modelscope: 'modelscope',
  groq: 'groq',
  mistral: 'mistral',
  ollama: 'ollama',
  'lm-studio': 'lmstudio',
  lmstudio: 'lmstudio',
  nvidia: 'nvidia',
  bedrock: 'aws-bedrock',
  'aws-bedrock': 'aws-bedrock',
  vertexai: 'vertexai',
  xai: 'grok',
  grok: 'grok',
  siliconflow: 'silicon',
  silicon: 'silicon',
  github: 'github',
  'github-copilot': 'github-copilot',
  copilot: 'github-copilot',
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
  mimo: 'mimo',
  ppio: 'ppio',
  qiniu: 'qiniu',
  sophnet: 'sophnet',
  tokendance: 'tokendance',
}

/** Explicit curated backend_id prefix -> bundled provider asset key (no fuzzy display-name guessing). */
const KNOWN_BACKEND_ICON_KEYS: Record<string, string> = {
  'claude-code': 'claude-code',
  'claude-cli': 'claude-code',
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
  gemini: 'gemini',
  google: 'google',
  'deepseek-cli': 'deepseek',
  deepseek: 'deepseek',
  openrouter: 'openrouter',
  ollama: 'ollama',
  lmstudio: 'lmstudio',
  'lm-studio': 'lmstudio',
  'opencode-cli': 'opencode',
  'opencode-acp': 'opencode',
  opencode: 'opencode',
  'cursor-acp': 'cursor',
  'cursor-cli': 'cursor',
  cursor: 'cursor',
  'devin-acp': 'devin',
  'devin-cli': 'devin',
  devin: 'devin',
  'github-copilot': 'github-copilot',
  copilot: 'github-copilot',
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
  'kimi-code': 'moonshot',
  'kimi-cli': 'moonshot',
  kimi: 'moonshot',
  bailian: 'bailian',
  dashscope: 'bailian',
  'qwen-code': 'bailian',
  'qwen-cli': 'bailian',
  qwen: 'bailian',
  zhipu: 'zhipu',
  glm: 'zhipu',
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

const KNOWN_BACKEND_ENTRIES: [string, string][] = Object.entries(KNOWN_BACKEND_ICON_KEYS).sort(
  (a, b) => b[0].length - a[0].length,
)

function isNeutralKey(value: string | null | undefined): boolean {
  return value?.trim().toLowerCase() === 'neutral'
}

function resolveAvailableKey(
  raw: string | null | undefined,
  kind: BackendKind | string | null | undefined,
  urls: Record<string, string>,
): string {
  if (!raw) return ''
  const trimmed = raw.trim().toLowerCase()
  if (!trimmed || trimmed === 'neutral') return ''
  const canonical = BRAND_ALIASES[trimmed] ?? trimmed
  if (kind === 'cli') {
    if (canonical === 'claude' && providerIconAsset('claude-code', urls)) {
      return 'claude-code'
    }
    if (canonical === 'gemini' && providerIconAsset('gemini-cli', urls)) {
      return 'gemini-cli'
    }
  }
  return providerIconAsset(canonical, urls) ? canonical : ''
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

/** Resolve `iconKey` -> light/dark asset URLs; `urls` parameter is injectable for unit tests. */
export function providerIconAsset(iconKey: string, urls: Record<string, string> = URLS): ProviderIconAsset | null {
  if (!iconKey) return null
  const normalized = BRAND_ALIASES[iconKey.toLowerCase()] ?? iconKey.toLowerCase()
  const at = (file: string): string | undefined => urls[`${DIR}${file}.svg`]
  const darkOnly = at(`${normalized}-dark`)
  const light = at(`${normalized}-light`) ?? at(normalized) ?? darkOnly
  return light ? { light, dark: darkOnly ?? light } : null
}

/** Resolve an explicit backend identifier (and optional product_icon_key / brand_key / kind / display_name) to a bundled provider icon key. */
export function iconKeyForBackend(
  backendId: string | undefined,
  productIconKey?: string | null,
  brandKey?: string | null,
  kind?: BackendKind | string | null,
  displayName?: string | null,
  urls: Record<string, string> = URLS,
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
  return ''
}

/** Resolve a backend status object (supporting daemon UUIDv7 backend_id via product_icon_key / brand_key / kind / display_name). */
export function iconKeyForBackendStatus(
  backend:
    | (Pick<AgentBackendStatus, 'backend_id'> &
        Partial<Pick<AgentBackendStatus, 'display_name' | 'kind' | 'product_icon_key' | 'brand_key'>>)
    | null
    | undefined,
  urls: Record<string, string> = URLS,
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
