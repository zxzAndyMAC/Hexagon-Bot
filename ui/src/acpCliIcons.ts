// Single source of truth for all 73 official ACP/CLI/Harness icons (104 validated 24x24 SVGs:
// 73 primary + 31 `-mono.svg` companions) bundled under `./assets/acp-cli/`.
// Uses `?no-inline` asset URLs so large SVGs (e.g. `jcode.svg` at 61.7 KiB) and the full set
// stay out of the main `index-*.js` chunk and work cleanly in CSS `mask-image: url(...)`.

export type AcpCliIconTier = 'core' | 'orca_parity' | 'ecosystem' | 'protocol'
export type AcpCliColorMode = 'currentColor' | 'multicolor'
export type AcpCliRenderMode = 'img' | 'mask'

export interface AcpCliIconMeta {
  readonly slug: AcpCliIconSlug
  readonly name: string
  readonly vendor: string
  readonly tier: AcpCliIconTier
  readonly inOrca: boolean
  readonly colorMode: AcpCliColorMode
  readonly lightBgSafe: boolean
  readonly darkBgSafe: boolean
  readonly hasMono: boolean
}

export interface AcpCliResolvedAsset {
  readonly slug: AcpCliIconSlug
  readonly light: string
  readonly dark: string
  readonly lightMode: AcpCliRenderMode
  readonly darkMode: AcpCliRenderMode
  readonly mono: string | null
  readonly primary: string
  readonly meta: AcpCliIconMeta
}

export const ACP_CLI_SLUGS = [
  'codex',
  'claude',
  'agy',
  'gemini',
  'opencode',
  'devin',
  'copilot',
  'cursor-agent',
  'kiro',
  'cline',
  'roo',
  'aider',
  'goose',
  'amp',
  'droid',
  'auggie',
  'qwen',
  'vibe',
  'kimi',
  'crush',
  'trae',
  'windsurf',
  'codebuddy',
  'pi',
  'openclaw',
  'junie',
  'kilo',
  'qoder',
  'openhands',
  'acp',
  'dsh',
  'reasonix',
  'zcode',
  'grok',
  'minimax-code',
  'mimo-code',
  'muse',
  'autohand',
  'omp',
  'openclaude',
  'ante',
  'jcode',
  'rovo',
  'command-code',
  'continue',
  'hermes',
  'codebuff',
  'freebuff',
  'prime-agent',
  'glm',
  'codegeex',
  'lingma',
  'comate',
  'doubao',
  'coze',
  'gitlab-duo',
  'cortex-code',
  'bob',
  'poolside',
  'deepagents',
  'stakpak',
  'vtcode',
  'fast-agent',
  'nova',
  'warp',
  'forgecode',
  'swe-agent',
  'cody',
  'qodo',
  'plandex',
  'letta',
  'ollama',
  'lmstudio',
] as const

export type AcpCliIconSlug = (typeof ACP_CLI_SLUGS)[number]

export const ACP_CLI_ICON_CATALOG: readonly AcpCliIconMeta[] = [
  // core (6)
  { slug: 'codex', name: 'OpenAI Codex CLI', vendor: 'OpenAI', tier: 'core', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'claude', name: 'Anthropic Claude Code', vendor: 'Anthropic', tier: 'core', inOrca: true, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'agy', name: 'Google Antigravity', vendor: 'Google', tier: 'core', inOrca: true, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'gemini', name: 'Google Gemini CLI', vendor: 'Google', tier: 'core', inOrca: true, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'opencode', name: 'OpenCode', vendor: 'Anomaly / OpenCode', tier: 'core', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'devin', name: 'Devin / Cognition', vendor: 'Cognition AI', tier: 'core', inOrca: true, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },

  // ecosystem (batch 1: 23)
  { slug: 'copilot', name: 'GitHub Copilot CLI', vendor: 'GitHub', tier: 'ecosystem', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'cursor-agent', name: 'Cursor CLI / Agent', vendor: 'Anysphere / Cursor', tier: 'ecosystem', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'kiro', name: 'AWS Kiro CLI', vendor: 'Amazon Web Services', tier: 'ecosystem', inOrca: true, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'cline', name: 'Cline CLI', vendor: 'Cline Bot Inc.', tier: 'ecosystem', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'roo', name: 'Roo Code', vendor: 'Roo Code Inc.', tier: 'ecosystem', inOrca: false, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'aider', name: 'Aider', vendor: 'Aider AI', tier: 'ecosystem', inOrca: true, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'goose', name: 'Block Goose', vendor: 'Block', tier: 'ecosystem', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'amp', name: 'Sourcegraph Amp', vendor: 'Sourcegraph', tier: 'ecosystem', inOrca: true, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'droid', name: 'Factory Droid CLI', vendor: 'Factory AI', tier: 'ecosystem', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'auggie', name: 'Augment Code / Auggie CLI', vendor: 'Augment Code', tier: 'ecosystem', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'qwen', name: 'Qwen Code CLI', vendor: 'Alibaba Qwen', tier: 'ecosystem', inOrca: true, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: false, hasMono: true },
  { slug: 'vibe', name: 'Mistral Vibe CLI', vendor: 'Mistral AI', tier: 'ecosystem', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'kimi', name: 'Kimi CLI / Kimi Code', vendor: 'Moonshot AI', tier: 'ecosystem', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'crush', name: 'Charm Crush', vendor: 'Charmbracelet', tier: 'ecosystem', inOrca: true, colorMode: 'multicolor', lightBgSafe: false, darkBgSafe: true, hasMono: true },
  { slug: 'trae', name: 'Trae / Trae Agent', vendor: 'ByteDance / Trae', tier: 'ecosystem', inOrca: true, colorMode: 'multicolor', lightBgSafe: false, darkBgSafe: true, hasMono: true },
  { slug: 'windsurf', name: 'Windsurf', vendor: 'Cognition / Windsurf', tier: 'ecosystem', inOrca: false, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'codebuddy', name: 'Tencent CodeBuddy Code', vendor: 'Tencent', tier: 'ecosystem', inOrca: true, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'pi', name: 'pi ACP', vendor: 'Pi Coding Agent', tier: 'ecosystem', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'openclaw', name: 'OpenClaw', vendor: 'OpenClaw', tier: 'ecosystem', inOrca: true, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'junie', name: 'JetBrains Junie', vendor: 'JetBrains', tier: 'ecosystem', inOrca: false, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'kilo', name: 'Kilo Code', vendor: 'Kilo Org', tier: 'ecosystem', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'qoder', name: 'Qoder CLI', vendor: 'Alibaba Qoder', tier: 'ecosystem', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'openhands', name: 'OpenHands CLI', vendor: 'All Hands AI', tier: 'ecosystem', inOrca: false, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: false, hasMono: true },

  // protocol (1)
  { slug: 'acp', name: 'Agent Client Protocol (ACP)', vendor: 'ACP / Zed Industries & Community', tier: 'protocol', inOrca: false, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },

  // orca_parity (19)
  { slug: 'dsh', name: 'DeepSeek Harness', vendor: 'DeepSeek', tier: 'orca_parity', inOrca: true, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'reasonix', name: 'DeepSeek Reasonix', vendor: 'esengine / DeepSeek-Reasonix', tier: 'orca_parity', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'zcode', name: 'ZCode', vendor: 'Zhipu AI / Z.ai', tier: 'orca_parity', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'grok', name: 'xAI Grok CLI / Build', vendor: 'xAI', tier: 'orca_parity', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'minimax-code', name: 'MiniMax Code', vendor: 'MiniMax', tier: 'orca_parity', inOrca: true, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'mimo-code', name: 'Xiaomi MiMo Code', vendor: 'Xiaomi', tier: 'orca_parity', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'muse', name: 'Meta Muse Code', vendor: 'Meta', tier: 'orca_parity', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'autohand', name: 'Autohand Code', vendor: 'Autohand AI', tier: 'orca_parity', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'omp', name: 'OMP (Oh-My-Pi)', vendor: 'Oh-My-Pi', tier: 'orca_parity', inOrca: true, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'openclaude', name: 'OpenClaude', vendor: 'OpenClaude', tier: 'orca_parity', inOrca: true, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'ante', name: 'Ante', vendor: 'Antigma Labs', tier: 'orca_parity', inOrca: true, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'jcode', name: 'Jcode', vendor: '1jehuang / Jcode', tier: 'orca_parity', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'rovo', name: 'Atlassian Rovo Dev CLI', vendor: 'Atlassian', tier: 'orca_parity', inOrca: true, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'command-code', name: 'Command Code', vendor: 'Command Code', tier: 'orca_parity', inOrca: true, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'continue', name: 'Continue CLI', vendor: 'Continue Dev', tier: 'orca_parity', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'hermes', name: 'Nous Research Hermes Agent', vendor: 'Nous Research', tier: 'orca_parity', inOrca: true, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'codebuff', name: 'Codebuff', vendor: 'Codebuff AI', tier: 'orca_parity', inOrca: true, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'freebuff', name: 'Freebuff', vendor: 'Codebuff / Freebuff', tier: 'orca_parity', inOrca: true, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'prime-agent', name: 'Prime Agent', vendor: 'Prime Intellect', tier: 'orca_parity', inOrca: true, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },

  // ecosystem (batch 2: 24)
  { slug: 'glm', name: 'Zhipu GLM Agent / GLM CLI', vendor: 'Zhipu AI', tier: 'ecosystem', inOrca: false, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'codegeex', name: 'Zhipu CodeGeeX', vendor: 'Zhipu AI', tier: 'ecosystem', inOrca: false, colorMode: 'multicolor', lightBgSafe: false, darkBgSafe: true, hasMono: true },
  { slug: 'lingma', name: 'Tongyi Lingma', vendor: 'Alibaba Cloud', tier: 'ecosystem', inOrca: false, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'comate', name: 'Baidu Comate', vendor: 'Baidu', tier: 'ecosystem', inOrca: false, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'doubao', name: 'Doubao / Volcengine Ark Coding', vendor: 'ByteDance / Volcengine', tier: 'ecosystem', inOrca: false, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'coze', name: 'Coze CLI', vendor: 'ByteDance / Coze', tier: 'ecosystem', inOrca: false, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'gitlab-duo', name: 'GitLab Duo CLI', vendor: 'GitLab', tier: 'ecosystem', inOrca: false, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'cortex-code', name: 'Snowflake Cortex Code', vendor: 'Snowflake', tier: 'ecosystem', inOrca: false, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'bob', name: 'IBM Bob', vendor: 'IBM', tier: 'ecosystem', inOrca: false, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'poolside', name: 'Poolside', vendor: 'Poolside AI', tier: 'ecosystem', inOrca: false, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'deepagents', name: 'LangChain DeepAgents', vendor: 'LangChain', tier: 'ecosystem', inOrca: false, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'stakpak', name: 'Stakpak', vendor: 'Stakpak', tier: 'ecosystem', inOrca: false, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'vtcode', name: 'VT Code', vendor: 'VTCode', tier: 'ecosystem', inOrca: false, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'fast-agent', name: 'fast-agent', vendor: 'evalstate', tier: 'ecosystem', inOrca: false, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'nova', name: 'Compass Nova', vendor: 'Compass AI', tier: 'ecosystem', inOrca: false, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'warp', name: 'Warp / Oz Agent', vendor: 'Warp', tier: 'ecosystem', inOrca: false, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'forgecode', name: 'ForgeCode CLI', vendor: 'ForgeCode', tier: 'ecosystem', inOrca: false, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'swe-agent', name: 'SWE-agent', vendor: 'Princeton NLP / SWE-agent', tier: 'ecosystem', inOrca: false, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'cody', name: 'Sourcegraph Cody', vendor: 'Sourcegraph', tier: 'ecosystem', inOrca: false, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'qodo', name: 'Qodo Command CLI', vendor: 'Qodo', tier: 'ecosystem', inOrca: false, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'plandex', name: 'Plandex CLI', vendor: 'Plandex AI', tier: 'ecosystem', inOrca: false, colorMode: 'multicolor', lightBgSafe: true, darkBgSafe: true, hasMono: true },
  { slug: 'letta', name: 'Letta Code CLI', vendor: 'Letta AI', tier: 'ecosystem', inOrca: false, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'ollama', name: 'Ollama CLI (ollama launch)', vendor: 'Ollama', tier: 'ecosystem', inOrca: false, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
  { slug: 'lmstudio', name: 'LM Studio (lms CLI)', vendor: 'LM Studio', tier: 'ecosystem', inOrca: false, colorMode: 'currentColor', lightBgSafe: true, darkBgSafe: true, hasMono: false },
] as const

export const ACP_CLI_META_BY_SLUG: Readonly<Record<AcpCliIconSlug, AcpCliIconMeta>> = Object.fromEntries(
  ACP_CLI_ICON_CATALOG.map((entry) => [entry.slug, entry]),
) as Record<AcpCliIconSlug, AcpCliIconMeta>

/**
 * Exhaustive alias map covering all 47 Orca agent IDs, `detectCmd` / `detectCmdAliases`,
 * ACP Registry IDs, and common Hexagon / ecosystem CLI identifiers.
 * Every key is stored in normalized kebab-case form.
 */
export const ACP_CLI_ALIASES: Readonly<Record<string, AcpCliIconSlug>> = {
  // Claude Code & variants
  'claude-agent-teams': 'claude',
  'claude-code': 'claude',
  'claude-acp': 'claude',
  'claude-cli': 'claude',

  // OpenCode & variants
  opencode2: 'opencode',
  'opencode-cli': 'opencode',
  'opencode-acp': 'opencode',

  // Qoder & China variant
  'qoder-cn': 'qoder',
  qodercli: 'qoder',
  qoderclicn: 'qoder',
  qodercn: 'qoder',

  // DeepSeek Harness & Reasonix
  dsb: 'dsh',
  'dsh-tui': 'dsh',
  dst: 'dsh',
  'deepseek-harness': 'dsh',
  'deepseek-build': 'dsh',
  'deepseek-reasonix': 'reasonix',

  // Qwen Code CLI
  'qwen-code': 'qwen',
  'qwen-cli': 'qwen',

  // Kimi Code CLI
  'kimi-code': 'kimi',
  'kimi-cli': 'kimi',

  // Zhipu GLM / Z.ai / ZCode
  zhipu: 'glm',
  zhipuai: 'glm',
  'z-ai': 'glm',
  zai: 'glm',
  'glm-cli': 'glm',
  'glm-acp': 'glm',
  'glm-acp-agent': 'glm',
  'zcode-cli': 'zcode',

  // Antigravity
  antigravity: 'agy',
  'antigravity-acp': 'agy',
  'agy-acp': 'agy',

  // Cursor
  cursor: 'cursor-agent',
  'cursor-cli': 'cursor-agent',
  'cursor-acp': 'cursor-agent',

  // Augment / Auggie
  aug: 'auggie',
  augment: 'auggie',
  'augment-code': 'auggie',

  // Mistral Vibe
  'mistral-vibe': 'vibe',
  'vibe-cli': 'vibe',

  // AWS Kiro
  'kiro-cli': 'kiro',
  'aws-kiro': 'kiro',

  // Tencent CodeBuddy
  cbc: 'codebuddy',
  'codebuddy-code': 'codebuddy',

  // Trae
  traecli: 'trae',
  'trae-cli': 'trae',
  'trae-agent': 'trae',

  // Xiaomi MiMo Code & MiniMax Code
  mimo: 'mimo-code',
  'xiaomi-mimo': 'mimo-code',
  mcode: 'minimax-code',
  'minimax-cli': 'minimax-code',

  // Continue CLI
  cn: 'continue',
  'continue-cli': 'continue',
  'continue-dev': 'continue',

  // Atlassian Rovo Dev
  acli: 'rovo',
  'rovo-dev': 'rovo',
  'atlassian-rovo': 'rovo',

  // GitHub Copilot CLI
  'github-copilot': 'copilot',
  'github-copilot-cli': 'copilot',
  'copilot-cli': 'copilot',

  // Gemini CLI
  'gemini-cli': 'gemini',
  'gemini-acp': 'gemini',

  // Codex CLI
  'codex-cli': 'codex',
  'codex-acp': 'codex',

  // Devin
  'devin-acp': 'devin',
  'devin-cli': 'devin',

  // Factory Droid
  'factory-droid': 'droid',
  'droid-cli': 'droid',

  // Pi / Oh-My-Pi
  'pi-acp': 'pi',
  'pi-cli': 'pi',
  'oh-my-pi': 'omp',

  // xAI Grok
  'grok-build': 'grok',
  'grok-cli': 'grok',

  // Meta Muse
  'muse-code': 'muse',
  'meta-muse': 'muse',

  // LM Studio & Ollama
  'lm-studio': 'lmstudio',
  lms: 'lmstudio',
  'lms-cli': 'lmstudio',
  'ollama-cli': 'ollama',

  // Ecosystem convenience aliases
  'aider-cli': 'aider',
  'goose-cli': 'goose',
  'cline-cli': 'cline',
  'roo-code': 'roo',
  roocode: 'roo',
  'amp-acp': 'amp',
  ampcode: 'amp',
  'sourcegraph-amp': 'amp',
  'charm-crush': 'crush',
  charm: 'crush',
  kilocode: 'kilo',
  'kilo-code': 'kilo',
  'openhands-cli': 'openhands',
  'jetbrains-junie': 'junie',
  'autohand-code': 'autohand',
  'hermes-agent': 'hermes',
  'nous-hermes': 'hermes',
  'tongyi-lingma': 'lingma',
  'baidu-comate': 'comate',
  'coze-cli': 'coze',
  'gitlab-duo-cli': 'gitlab-duo',
  'snowflake-cortex-code': 'cortex-code',
  'ibm-bob': 'bob',
  'langchain-deepagents': 'deepagents',
  'vt-code': 'vtcode',
  'compass-nova': 'nova',
  'warp-cli': 'warp',
  'oz-agent': 'warp',
  'forgecode-cli': 'forgecode',
  'forge-code': 'forgecode',
  sweagent: 'swe-agent',
  'sourcegraph-cody': 'cody',
  'qodo-command': 'qodo',
  codiumai: 'qodo',
  'plandex-cli': 'plandex',
  'letta-code': 'letta',
  'agent-client-protocol': 'acp',
  'acp-protocol': 'acp',
}

const ACP_CLI_DIR = './assets/acp-cli/'

/**
 * Vite `?no-inline` URL table for all 104 validated SVGs.
 * Prevents large assets (e.g. `jcode.svg`) and the 104-file pack from inflating `index-*.js`,
 * and guarantees clean `/assets/*.svg` URLs for CSS `mask-image: url(...)`.
 */
export const ACP_CLI_URLS = import.meta.glob('./assets/acp-cli/*.svg', {
  eager: true,
  query: '?no-inline',
  import: 'default',
}) as Record<string, string>

/** Normalize a raw agent/CLI identifier into lowercase kebab-case. */
export function normalizeAcpCliToken(raw: string | null | undefined): string {
  if (!raw) return ''
  return raw
    .trim()
    .toLowerCase()
    .replace(/[\s_]+/g, '-')
    .replace(/-+/g, '-')
    .replace(/^-+|-+$/g, '')
}

export function isAcpCliSlug(value: string): value is AcpCliIconSlug {
  return Object.prototype.hasOwnProperty.call(ACP_CLI_META_BY_SLUG, value)
}

/**
 * Resolve any canonical ACP/CLI slug or alias (case-insensitive, whitespace/underscore tolerant).
 * When `fallbackToAcp` is true, any non-empty unknown external ACP/CLI identifier resolves to `'acp'`.
 */
export function resolveAcpCliSlug(
  input: string | null | undefined,
  options?: { fallbackToAcp?: boolean },
): AcpCliIconSlug | null {
  const normalized = normalizeAcpCliToken(input)
  if (!normalized || normalized === 'neutral') return null
  if (isAcpCliSlug(normalized)) return normalized
  const aliased = ACP_CLI_ALIASES[normalized]
  if (aliased) return aliased
  return options?.fallbackToAcp ? 'acp' : null
}

/** Resolve an ACP/CLI slug or alias to its dual-theme asset URLs and render modes. */
export function resolveAcpCliIconAsset(
  slugOrAlias: string,
  options?: { fallbackToAcp?: boolean; urls?: Record<string, string> },
): AcpCliResolvedAsset | null {
  const slug = resolveAcpCliSlug(slugOrAlias, { fallbackToAcp: options?.fallbackToAcp })
  if (!slug) return null
  const meta = ACP_CLI_META_BY_SLUG[slug]
  const table = options?.urls ?? ACP_CLI_URLS
  const primary = table[`${ACP_CLI_DIR}${slug}.svg`]
  if (!primary) return null
  const mono = meta.hasMono ? (table[`${ACP_CLI_DIR}${slug}-mono.svg`] ?? null) : null

  if (meta.colorMode === 'currentColor') {
    return {
      slug,
      light: primary,
      dark: primary,
      lightMode: 'mask',
      darkMode: 'mask',
      mono: primary,
      primary,
      meta,
    }
  }

  // Multicolor with `lightBgSafe === false` and/or `darkBgSafe === false`:
  // automatically switch to `-mono.svg` CSS mask on the unsafe theme while preserving full color on the safe theme.
  if ((!meta.lightBgSafe || !meta.darkBgSafe) && mono) {
    return {
      slug,
      light: meta.lightBgSafe ? primary : mono,
      dark: meta.darkBgSafe ? primary : mono,
      lightMode: meta.lightBgSafe ? 'img' : 'mask',
      darkMode: meta.darkBgSafe ? 'img' : 'mask',
      mono,
      primary,
      meta,
    }
  }

  return {
    slug,
    light: primary,
    dark: primary,
    lightMode: 'img',
    darkMode: 'img',
    mono,
    primary,
    meta,
  }
}
