// Provider & brand icon lookup (components A13b + D32 authentic official brand SVGs).
// Bundled SVG assets live under `./assets/providers/`. Missing keys fall back to neutral `cpu`/`plug` icon.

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
  bailian: 'bailian',
  'claude-code': 'claude-code',
  claude: 'claude',
  anthropic: 'anthropic',
  codex: 'codex',
  openai: 'openai',
  chatgpt: 'openai',
  antigravity: 'antigravity',
  agy: 'antigravity',
  'gemini-cli': 'gemini-cli',
  gemini: 'gemini',
  google: 'google',
  'google-workspace': 'google',
  opencode: 'opencode',
  devin: 'devin',
  cursor: 'cursor',
  deepseek: 'deepseek',
  openrouter: 'openrouter',
  zhipu: 'zhipu',
  volcengine: 'volcengine',
  moonshot: 'moonshot',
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
  claude: 'claude',
  anthropic: 'anthropic',
  codex: 'codex',
  openai: 'openai',
  antigravity: 'antigravity',
  agy: 'antigravity',
  'gemini-cli': 'gemini-cli',
  gemini: 'gemini',
  google: 'google',
  deepseek: 'deepseek',
  openrouter: 'openrouter',
  ollama: 'ollama',
  lmstudio: 'lmstudio',
  'lm-studio': 'lmstudio',
  opencode: 'opencode',
  cursor: 'cursor',
  devin: 'devin',
  'github-copilot': 'github-copilot',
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
  bailian: 'bailian',
  dashscope: 'bailian',
  qwen: 'bailian',
  zhipu: 'zhipu',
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

/** Resolve `iconKey` -> light/dark asset URLs; `urls` parameter is injectable for unit tests. */
export function providerIconAsset(iconKey: string, urls: Record<string, string> = URLS): ProviderIconAsset | null {
  if (!iconKey) return null
  const normalized = BRAND_ALIASES[iconKey.toLowerCase()] ?? iconKey.toLowerCase()
  const at = (file: string): string | undefined => urls[`${DIR}${file}.svg`]
  const darkOnly = at(`${normalized}-dark`)
  const light = at(`${normalized}-light`) ?? at(normalized) ?? darkOnly
  return light ? { light, dark: darkOnly ?? light } : null
}

/** Resolve an explicit backend identifier (or optional brand_key / product_icon_key) to a known provider icon key. */
export function iconKeyForBackend(
  backendId: string | undefined,
  productIconKey?: string | null,
  brandKey?: string | null,
): string {
  if (productIconKey && productIconKey.trim()) {
    const k = productIconKey.trim().toLowerCase()
    return BRAND_ALIASES[k] ?? k
  }
  if (brandKey && brandKey.trim()) {
    const k = brandKey.trim().toLowerCase()
    return BRAND_ALIASES[k] ?? k
  }
  if (!backendId) return ''
  const lower = backendId.toLowerCase()
  for (const [prefix, key] of Object.entries(KNOWN_BACKEND_ICON_KEYS)) {
    if (lower === prefix || lower.startsWith(`${prefix}-`) || lower.startsWith(`${prefix}_`) || lower.includes(`:${prefix}`)) {
      return key
    }
  }
  return ''
}
