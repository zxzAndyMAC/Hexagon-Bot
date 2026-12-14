// Provider brand icon lookup (components A13b).
// Bundled SVG assets live under `./assets/providers/`. Missing keys fall back to neutral `cpu` icon.

export type ProviderIconAsset = { light: string; dark: string }

const DIR = './assets/providers/'

const URLS = import.meta.glob('./assets/providers/*.svg', {
  eager: true,
  query: '?url',
  import: 'default',
}) as Record<string, string>

/** Explicit curated backend_id prefix -> bundled provider asset key (no fuzzy display-name guessing). */
const KNOWN_BACKEND_ICON_KEYS: Record<string, string> = {
  'claude-code': 'claude-code',
  anthropic: 'anthropic',
  codex: 'openai',
  openai: 'openai',
  gemini: 'google',
  google: 'google',
  deepseek: 'deepseek',
  openrouter: 'openrouter',
  ollama: 'ollama',
  lmstudio: 'lmstudio',
  opencode: 'opencode',
  github: 'github-copilot',
  mistral: 'mistral',
  groq: 'groq',
  minimax: 'minimax',
  moonshot: 'moonshot',
}

/** Resolve `iconKey` -> light/dark asset URLs; `urls` parameter is injectable for unit tests. */
export function providerIconAsset(iconKey: string, urls: Record<string, string> = URLS): ProviderIconAsset | null {
  if (!iconKey) return null
  const at = (file: string): string | undefined => urls[`${DIR}${file}.svg`]
  const darkOnly = at(`${iconKey}-dark`)
  const light = at(`${iconKey}-light`) ?? at(iconKey) ?? darkOnly
  return light ? { light, dark: darkOnly ?? light } : null
}

/** Resolve an explicit backend identifier to a known provider icon key, or `''` for neutral icon. */
export function iconKeyForBackend(backendId: string | undefined): string {
  if (!backendId) return ''
  const lower = backendId.toLowerCase()
  for (const [prefix, key] of Object.entries(KNOWN_BACKEND_ICON_KEYS)) {
    if (lower === prefix || lower.startsWith(`${prefix}-`) || lower.startsWith(`${prefix}_`) || lower.includes(`:${prefix}`)) {
      return key
    }
  }
  return ''
}
