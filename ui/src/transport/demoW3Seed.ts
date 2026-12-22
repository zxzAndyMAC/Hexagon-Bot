// Wave 3 deterministic demo seed data strictly conforming to `@hexagon/protocol-ts`.
// Includes all 59 provider presets, demo services (LocalNoKey + Stored), connectors, projects,
// 5h/7d quota windows, keep awake state, backend update metadata, look-around suggestions,
// authoritative NeedsYou entries, workspace files with deterministic SHA-256 hex, and turn diffs.
import type {
  AgentBackendStatus,
  BackendUpdateInfo,
  CanonicalSessionSnapshot,
  ConnectorView,
  KeepAwakeState,
  LookAroundSuggestion,
  ModelDescriptor,
  NativeExecutionMode,
  NeedsYouEntry,
  ProjectEntry,
  ProviderPresetView,
  QuotaWindow,
  ServiceView,
  SessionId,
  SteerCapability,
  TurnDiffSnapshot,
  WorkspaceScope,
} from '@hexagon/protocol-ts'

export const DEMO_PROVIDER_PRESETS: ProviderPresetView[] = [
  // Cloud Flagship Providers
  { id: 'openai', name: 'OpenAI', protocol: 'open_ai_responses', default_base_url: 'https://api.openai.com/v1', brand_key: 'openai', category: 'cloud', docs_url: 'https://platform.openai.com/docs', example_models: ['gpt-5.3-codex', 'gpt-5', 'o4-mini'] },
  { id: 'anthropic', name: 'Anthropic', protocol: 'anthropic_messages', default_base_url: 'https://api.anthropic.com', brand_key: 'anthropic', category: 'cloud', docs_url: 'https://docs.anthropic.com', example_models: ['claude-sonnet-4-6', 'claude-opus-4-6'] },
  { id: 'google-gemini', name: 'Google Gemini', protocol: 'gemini_native', default_base_url: 'https://generativelanguage.googleapis.com', brand_key: 'gemini', category: 'cloud', docs_url: 'https://ai.google.dev/docs', example_models: ['gemini-2.5-pro', 'gemini-2.5-flash'] },
  { id: 'deepseek', name: 'DeepSeek', protocol: 'open_ai_chat', default_base_url: 'https://api.deepseek.com/v1', brand_key: 'deepseek', category: 'cloud', docs_url: 'https://api-docs.deepseek.com', example_models: ['deepseek-reasoner', 'deepseek-chat'] },
  { id: 'bailian', name: 'Alibaba Bailian (DashScope)', protocol: 'open_ai_chat', default_base_url: 'https://dashscope.aliyuncs.com/compatible-mode/v1', brand_key: 'bailian', category: 'cloud', example_models: ['qwen3-coder-plus', 'qwen-max'] },
  { id: 'volcengine', name: 'Volcengine Ark', protocol: 'open_ai_chat', default_base_url: 'https://ark.cn-beijing.volces.com/api/v3', brand_key: 'volcengine', category: 'cloud', example_models: ['doubao-1.5-pro-256k'] },
  { id: 'zhipu', name: 'Zhipu AI (GLM)', protocol: 'open_ai_chat', default_base_url: 'https://open.bigmodel.cn/api/paas/v4', brand_key: 'zhipu', category: 'cloud', example_models: ['glm-4.5', 'glm-4-plus'] },
  { id: 'z-ai', name: 'Z.AI Global', protocol: 'open_ai_chat', default_base_url: 'https://api.z.ai/api/paas/v4', brand_key: 'z-ai', category: 'cloud', example_models: ['glm-4.5'] },
  { id: 'moonshot', name: 'Moonshot (Kimi)', protocol: 'open_ai_chat', default_base_url: 'https://api.moonshot.cn/v1', brand_key: 'moonshot', category: 'cloud', example_models: ['kimi-k2', 'moonshot-v1-128k'] },
  { id: 'minimax', name: 'MiniMax', protocol: 'open_ai_chat', default_base_url: 'https://api.minimax.chat/v1', brand_key: 'minimax', category: 'cloud', example_models: ['MiniMax-M1', 'abab6.5s-chat'] },
  { id: 'mistral', name: 'Mistral AI', protocol: 'open_ai_chat', default_base_url: 'https://api.mistral.ai/v1', brand_key: 'mistral', category: 'cloud', example_models: ['codestral-latest', 'mistral-large-latest'] },
  { id: 'xai', name: 'xAI (Grok)', protocol: 'open_ai_chat', default_base_url: 'https://api.x.ai/v1', brand_key: 'grok', category: 'cloud', example_models: ['grok-3', 'grok-3-mini'] },
  { id: 'groq', name: 'Groq', protocol: 'open_ai_chat', default_base_url: 'https://api.groq.com/openai/v1', brand_key: 'groq', category: 'cloud', example_models: ['llama-3.3-70b-versatile', 'qwen-qwq-32b'] },
  { id: 'cerebras', name: 'Cerebras', protocol: 'open_ai_chat', default_base_url: 'https://api.cerebras.ai/v1', brand_key: 'cerebras', category: 'cloud', example_models: ['llama-3.3-70b'] },
  { id: 'azure-openai', name: 'Azure AI Foundry', protocol: 'open_ai_chat', default_base_url: 'https://models.inference.ai.azure.com', brand_key: 'azureai', category: 'cloud', example_models: ['gpt-5', 'gpt-4.1'] },
  { id: 'aws-bedrock', name: 'AWS Bedrock Gateway', protocol: 'anthropic_messages', default_base_url: 'https://bedrock-runtime.us-east-1.amazonaws.com', brand_key: 'aws-bedrock', category: 'cloud', example_models: ['anthropic.claude-sonnet-4-6'] },
  { id: 'vertex-ai', name: 'Google Vertex AI', protocol: 'gemini_native', default_base_url: 'https://us-central1-aiplatform.googleapis.com', brand_key: 'vertexai', category: 'cloud', example_models: ['gemini-2.5-pro'] },
  { id: 'stepfun', name: 'StepFun', protocol: 'open_ai_chat', default_base_url: 'https://api.stepfun.com/v1', brand_key: 'step', category: 'cloud', example_models: ['step-2-16k'] },
  { id: 'baichuan', name: 'Baichuan', protocol: 'open_ai_chat', default_base_url: 'https://api.baichuan-ai.com/v1', brand_key: 'baichuan', category: 'cloud', example_models: ['Baichuan4-Turbo'] },
  { id: 'baidu-cloud', name: 'Baidu Qianfan', protocol: 'open_ai_chat', default_base_url: 'https://qianfan.baidubce.com/v2', brand_key: 'baidu-cloud', category: 'cloud', example_models: ['ernie-4.5-turbo-128k'] },
  { id: 'tencent-cloud', name: 'Tencent Cloud TI', protocol: 'open_ai_chat', default_base_url: 'https://api.hunyuan.cloud.tencent.com/v1', brand_key: 'tencent-cloud-ti', category: 'cloud', example_models: ['hunyuan-turbos-latest'] },
  { id: 'mimo', name: 'Xiaomi MiMo', protocol: 'open_ai_chat', default_base_url: 'https://api.xiaomimimo.com/v1', brand_key: 'mimo', category: 'cloud', example_models: ['mimo-7b-rl'] },
  { id: 'longcat', name: 'Meituan LongCat', protocol: 'open_ai_chat', default_base_url: 'https://api.longcat.chat/v1', brand_key: 'longcat', category: 'cloud', example_models: ['longcat-flash'] },
  { id: 'nvidia', name: 'NVIDIA NIM', protocol: 'open_ai_chat', default_base_url: 'https://integrate.api.nvidia.com/v1', brand_key: 'nvidia', category: 'cloud', example_models: ['meta/llama-3.3-70b-instruct'] },
  { id: 'intel', name: 'Intel Tiber AI', protocol: 'open_ai_chat', default_base_url: 'https://api.cloud.intel.com/v1', brand_key: 'intel', category: 'cloud', example_models: ['qwen2.5-coder-32b'] },
  // Aggregators & Routers
  { id: 'openrouter', name: 'OpenRouter', protocol: 'open_ai_chat', default_base_url: 'https://openrouter.ai/api/v1', brand_key: 'openrouter', category: 'aggregator', example_models: ['anthropic/claude-sonnet-4-6', 'openai/gpt-5'] },
  { id: 'siliconflow', name: 'SiliconFlow', protocol: 'open_ai_chat', default_base_url: 'https://api.siliconflow.cn/v1', brand_key: 'silicon', category: 'aggregator', example_models: ['deepseek-ai/DeepSeek-R1', 'Qwen/Qwen3-Coder'] },
  { id: 'together', name: 'Together AI', protocol: 'open_ai_chat', default_base_url: 'https://api.together.xyz/v1', brand_key: 'together', category: 'aggregator', example_models: ['deepseek-ai/DeepSeek-V3'] },
  { id: 'fireworks', name: 'Fireworks AI', protocol: 'open_ai_chat', default_base_url: 'https://api.fireworks.ai/inference/v1', brand_key: 'fireworks', category: 'aggregator', example_models: ['accounts/fireworks/models/deepseek-r1'] },
  { id: 'github-models', name: 'GitHub Models', protocol: 'open_ai_chat', default_base_url: 'https://models.github.ai/inference', brand_key: 'github-copilot', category: 'aggregator', example_models: ['openai/gpt-5', 'anthropic/claude-sonnet-4-5'] },
  { id: 'vercel-ai', name: 'Vercel AI Gateway', protocol: 'open_ai_chat', default_base_url: 'https://ai-gateway.vercel.sh/v1', brand_key: 'vercel', category: 'aggregator', example_models: ['anthropic/claude-sonnet-4-6'] },
  { id: 'litellm', name: 'LiteLLM Proxy', protocol: 'open_ai_chat', default_base_url: 'https://litellm.example.com/v1', brand_key: 'litellm', category: 'aggregator', example_models: ['claude-sonnet-4-6'] },
  { id: 'newapi', name: 'New API Gateway', protocol: 'open_ai_chat', default_base_url: 'https://api.newapi.pro/v1', brand_key: 'newapi', category: 'aggregator', example_models: ['gpt-5', 'claude-sonnet-4-6'] },
  { id: '302ai', name: '302.AI', protocol: 'open_ai_chat', default_base_url: 'https://api.302.ai/v1', brand_key: '302ai', category: 'aggregator', example_models: ['gpt-5', 'claude-sonnet-4-6'] },
  { id: 'aihubmix', name: 'AIHubMix', protocol: 'open_ai_chat', default_base_url: 'https://aihubmix.com/v1', brand_key: 'aihubmix', category: 'aggregator', example_models: ['gpt-5', 'claude-sonnet-4-6'] },
  { id: 'poe', name: 'Poe API', protocol: 'open_ai_chat', default_base_url: 'https://api.poe.com/v1', brand_key: 'poe', category: 'aggregator', example_models: ['Claude-Sonnet-4.5'] },
  { id: 'modelscope', name: 'ModelScope', protocol: 'open_ai_chat', default_base_url: 'https://api-inference.modelscope.cn/v1', brand_key: 'modelscope', category: 'aggregator', example_models: ['Qwen/Qwen3-Coder-480B'] },
  { id: 'huggingface', name: 'Hugging Face Inference', protocol: 'open_ai_chat', default_base_url: 'https://router.huggingface.co/v1', brand_key: 'huggingface', category: 'aggregator', example_models: ['Qwen/Qwen2.5-Coder-32B-Instruct'] },
  { id: 'ppio', name: 'PPIO Cloud', protocol: 'open_ai_chat', default_base_url: 'https://api.ppinfra.com/v3/openai', brand_key: 'ppio', category: 'aggregator', example_models: ['deepseek/deepseek-r1'] },
  { id: 'qiniu', name: 'Qiniu AI', protocol: 'open_ai_chat', default_base_url: 'https://api.qnaigc.com/v1', brand_key: 'qiniu', category: 'aggregator', example_models: ['deepseek-v3'] },
  { id: 'dmxapi', name: 'DMXAPI', protocol: 'open_ai_chat', default_base_url: 'https://www.dmxapi.cn/v1', brand_key: 'dmxapi', category: 'aggregator', example_models: ['gpt-5'] },
  { id: 'burncloud', name: 'BurnCloud', protocol: 'open_ai_chat', default_base_url: 'https://ai.burncloud.com/v1', brand_key: 'burncloud', category: 'aggregator', example_models: ['claude-sonnet-4-5'] },
  { id: 'cherryin', name: 'CherryIN', protocol: 'open_ai_chat', default_base_url: 'https://open.cherryin.ai/v1', brand_key: 'cherryin', category: 'aggregator', example_models: ['gpt-5'] },
  { id: 'ocoolai', name: 'OcoolAI', protocol: 'open_ai_chat', default_base_url: 'https://api.ocoolai.com/v1', brand_key: 'ocoolai', category: 'aggregator', example_models: ['gpt-5'] },
  { id: 'ph8', name: 'PH8 Gateway', protocol: 'open_ai_chat', default_base_url: 'https://ph8.co/openai/v1', brand_key: 'ph8', category: 'aggregator', example_models: ['gpt-5'] },
  { id: 'alayanew', name: 'AlayaNew', protocol: 'open_ai_chat', default_base_url: 'https://deepseek.alayanew.com/v1', brand_key: 'alayanew', category: 'aggregator', example_models: ['deepseek-r1'] },
  { id: 'ai-only', name: 'AI-Only', protocol: 'open_ai_chat', default_base_url: 'https://api.ai-only.cn/v1', brand_key: 'ai-only', category: 'aggregator', example_models: ['deepseek-v3'] },
  { id: 'lanyun', name: 'Lanyun MaaS', protocol: 'open_ai_chat', default_base_url: 'https://maas-api.lanyun.net/v1', brand_key: 'lanyun', category: 'aggregator', example_models: ['deepseek-r1'] },
  { id: 'sophnet', name: 'SophNet', protocol: 'open_ai_chat', default_base_url: 'https://www.sophnet.com/api/open-apis/v1', brand_key: 'sophnet', category: 'aggregator', example_models: ['DeepSeek-R1'] },
  { id: 'tokendance', name: 'TokenDance', protocol: 'open_ai_chat', default_base_url: 'https://api.tokendance.ai/v1', brand_key: 'tokendance', category: 'aggregator', example_models: ['gpt-5'] },
  { id: 'xirang', name: 'Xirang AI', protocol: 'open_ai_chat', default_base_url: 'https://wishub-x1.ctyun.cn/v1', brand_key: 'xirang', category: 'aggregator', example_models: ['deepseek-r1'] },
  { id: 'radeon-cloud', name: 'Radeon Cloud', protocol: 'open_ai_chat', default_base_url: 'https://api.radeoncloud.ai/v1', brand_key: 'radeon-cloud', category: 'aggregator', example_models: ['llama-3.3-70b'] },
  // Local Runtimes (LocalNoKey)
  { id: 'ollama', name: 'Ollama (Local)', protocol: 'open_ai_chat', default_base_url: 'http://127.0.0.1:11434/v1', brand_key: 'ollama', category: 'local', docs_url: 'https://ollama.com', example_models: ['qwen3-coder:32b', 'deepseek-r1:32b'] },
  { id: 'lmstudio', name: 'LM Studio (Local)', protocol: 'open_ai_chat', default_base_url: 'http://127.0.0.1:1234/v1', brand_key: 'lmstudio', category: 'local', docs_url: 'https://lmstudio.ai', example_models: ['qwen2.5-coder-32b-instruct'] },
  { id: 'omlx', name: 'oMLX (Apple Silicon)', protocol: 'open_ai_chat', default_base_url: 'http://127.0.0.1:8080/v1', brand_key: 'omlx', category: 'local', example_models: ['qwen3-32b-4bit'] },
  { id: 'gpustack', name: 'GPUStack (Local Cluster)', protocol: 'open_ai_chat', default_base_url: 'http://127.0.0.1:8000/v1', brand_key: 'gpustack', category: 'local', example_models: ['deepseek-r1'] },
  // Specialized
  { id: 'perplexity', name: 'Perplexity Sonar', protocol: 'open_ai_chat', default_base_url: 'https://api.perplexity.ai', brand_key: 'perplexity', category: 'specialized', example_models: ['sonar-reasoning-pro', 'sonar-pro'] },
  { id: 'jina', name: 'Jina AI', protocol: 'open_ai_chat', default_base_url: 'https://api.jina.ai/v1', brand_key: 'jina', category: 'specialized', example_models: ['jina-embeddings-v3'] },
  { id: 'voyage', name: 'Voyage AI', protocol: 'open_ai_chat', default_base_url: 'https://api.voyageai.com/v1', brand_key: 'voyage', category: 'specialized', example_models: ['voyage-code-3'] },
]

export function makeDemoServices(now: number): ServiceView[] {
  return [
    {
      id: 'svc-openai-direct',
      rev: 1,
      preset_id: 'openai',
      brand_key: 'openai',
      name: 'OpenAI Direct',
      protocol: 'open_ai_responses',
      endpoint_display: 'https://api.openai.com/v1',
      enabled: true,
      key_state: { kind: 'stored', fingerprint_redacted: 'sk-proj-...9a4f' },
      test_state: { kind: 'reachable', checked_at_ms: now - 120_000, latency_ms: 142, model_count: 8 },
      model_count: 8,
      is_background_utility: false,
    },
    {
      id: 'svc-deepseek-direct',
      rev: 1,
      preset_id: 'deepseek',
      brand_key: 'deepseek',
      name: 'DeepSeek API',
      protocol: 'open_ai_chat',
      endpoint_display: 'https://api.deepseek.com/v1',
      enabled: true,
      key_state: { kind: 'stored', fingerprint_redacted: 'sk-ds-...7c21' },
      test_state: { kind: 'untested' },
      model_count: 2,
      is_background_utility: true,
    },
    {
      id: 'svc-ollama-local',
      rev: 1,
      preset_id: 'ollama',
      brand_key: 'ollama',
      name: 'Ollama Local',
      protocol: 'open_ai_chat',
      endpoint_display: 'http://127.0.0.1:11434/v1',
      enabled: true,
      key_state: { kind: 'local_no_key' },
      test_state: { kind: 'untested' },
      model_count: 3,
      is_background_utility: false,
    },
  ]
}

export function makeDemoConnectors(): ConnectorView[] {
  return [
    {
      id: 'conn-github',
      kind: 'github',
      display_name: 'GitHub',
      status: 'connected',
      account_display: '@hexagon-dev',
      scopes: ['repo', 'pull_requests', 'checks:read'],
      brand_key: 'github',
      rev: 1,
    },
    {
      id: 'conn-linear',
      kind: 'linear',
      display_name: 'Linear',
      status: 'disconnected',
      account_display: null,
      scopes: ['issues:read', 'issues:write'],
      brand_key: 'linear',
      rev: 1,
    },
    {
      id: 'conn-slack',
      kind: 'slack',
      display_name: 'Slack',
      status: 'disconnected',
      account_display: null,
      scopes: ['channels:read', 'chat:write'],
      brand_key: 'slack',
      rev: 1,
    },
    {
      id: 'conn-notion',
      kind: 'notion',
      display_name: 'Notion',
      status: 'disconnected',
      account_display: null,
      scopes: ['pages:read', 'blocks:write'],
      brand_key: 'notion',
      rev: 1,
    },
    {
      id: 'conn-figma',
      kind: 'figma',
      display_name: 'Figma',
      status: 'disconnected',
      account_display: null,
      scopes: ['files:read'],
      brand_key: 'figma',
      rev: 1,
    },
    {
      id: 'conn-lark',
      kind: 'lark',
      display_name: 'Lark / Feishu',
      status: 'disconnected',
      account_display: null,
      scopes: ['docs:read', 'im:message'],
      brand_key: 'lark',
      rev: 1,
    },
  ]
}

export function makeDemoProjects(defaultWorkspace: WorkspaceScope, now: number): ProjectEntry[] {
  if (defaultWorkspace.kind === 'unbound') return []
  return [
    {
      project_id: 'proj-hexagon-main',
      workspace: defaultWorkspace,
      kind: defaultWorkspace.kind === 'git_repo' ? 'git_repo' : 'plain_folder',
      display_name: defaultWorkspace.display_name,
      default_bot_id: 'bot-architect',
      rules_markdown: '# Workspace Rules\n- Keep OKLCH token discipline\n- Run tests before finishing',
      pinned: true,
      archived: false,
      rev: 1,
      created_at_ms: now - 86_400_000,
      updated_at_ms: now - 300_000,
    },
  ]
}

export function makeDemoQuotaWindows(now: number): QuotaWindow[] {
  return [
    {
      backend_id: 'claude-code',
      pool_ref: 'claude-pro-max',
      metric: 'messages',
      window_id: '5h_rolling',
      duration_s: 18_000,
      remaining_bps: 7400,
      reset_at_ms: now + 9_400_000,
      observed_at_ms: now - 25_000,
      valid_until_ms: now + 300_000,
      source: 'anthropic-oauth',
      trust_tier: 'authoritative',
      enforcement: 'soft_warn',
      burn_rate_eta_s: 12_600,
    },
    {
      backend_id: 'claude-code',
      pool_ref: 'claude-pro-max',
      metric: 'messages',
      window_id: '7d_weekly',
      duration_s: 604_800,
      remaining_bps: 8200,
      reset_at_ms: now + 345_600_000,
      observed_at_ms: now - 25_000,
      valid_until_ms: now + 300_000,
      source: 'anthropic-oauth',
      trust_tier: 'authoritative',
      enforcement: 'informational',
      burn_rate_eta_s: null,
    },
    {
      backend_id: 'codex-acp',
      pool_ref: 'chatgpt-plus',
      metric: 'messages',
      window_id: '5h_rolling',
      duration_s: 18_000,
      remaining_bps: 1800,
      reset_at_ms: now + 2_280_000,
      observed_at_ms: now - 15_000,
      valid_until_ms: now + 300_000,
      source: 'codex-local-ledger',
      trust_tier: 'local_ledger',
      enforcement: 'soft_warn',
      burn_rate_eta_s: 2_280,
    },
    {
      backend_id: 'codex-acp',
      pool_ref: 'chatgpt-plus',
      metric: 'messages',
      window_id: '7d_weekly',
      duration_s: 604_800,
      remaining_bps: 6100,
      reset_at_ms: now + 432_000_000,
      observed_at_ms: now - 15_000,
      valid_until_ms: now + 300_000,
      source: 'codex-local-ledger',
      trust_tier: 'local_ledger',
      enforcement: 'informational',
      burn_rate_eta_s: null,
    },
  ]
}

export function makeDemoKeepAwake(): KeepAwakeState {
  return {
    mode: 'auto_while_active',
    active_assertion: false,
    active_task_count: 0,
    expires_at_ms: null,
    last_error: null,
  }
}

export function makeDemoBackendUpdates(now: number): BackendUpdateInfo[] {
  return [
    {
      backend_id: 'claude-code',
      installed_version: '1.0.34',
      latest_version: '1.0.34',
      channel: 'stable',
      install_path_kind: 'npm',
      status: 'up_to_date',
      release_summary_lines: [],
      checked_at_ms: now - 60_000,
      reason: null,
    },
    {
      backend_id: 'codex-acp',
      installed_version: '0.18.2',
      latest_version: '0.19.0',
      channel: 'stable',
      install_path_kind: 'homebrew',
      status: 'update_available',
      release_summary_lines: [
        'Improved ACP streaming turn resume stability',
        'Added support for extended reasoning budgets',
      ],
      checked_at_ms: now - 60_000,
      reason: null,
    },
  ]
}

export function makeDemoLookAroundSuggestions(scopeId: string, now: number): LookAroundSuggestion[] {
  return [
    {
      suggestion_id: 'sugg-ci-flaky',
      bot_id: 'bot-reviewer',
      workspace_scope_id: scopeId,
      title: 'Harden flaky snapshot timeout in browser integration test',
      evidence_summary: '2 recent runs exceeded 1200ms frame fetch budget under load.',
      status: 'pending',
      created_at_ms: now - 1_800_000,
    },
  ]
}

export function makeDemoNeedsYou(scopeId: string, now: number): NeedsYouEntry[] {
  return [
    {
      item_id: 'ny-look-around-1',
      title: 'Review Look-Around patrol suggestion',
      summary: 'Reviewer Bot spotted a flaky timeout threshold in browser capture tests.',
      severity: 'info',
      workspace_scope_id: scopeId,
      bot_id: 'bot-reviewer',
      detail: {
        kind: 'look_around_suggestion',
        suggestion: {
          suggestion_id: 'sugg-ci-flaky',
          bot_id: 'bot-reviewer',
          workspace_scope_id: scopeId,
          title: 'Harden flaky snapshot timeout in browser integration test',
          evidence_summary: '2 recent runs exceeded 1200ms frame fetch budget under load.',
          status: 'pending',
          created_at_ms: now - 1_800_000,
        },
      },
      requires_host_approval_receipt: false,
      rev: 1,
      created_at_ms: now - 1_800_000,
    },
  ]
}

export function makeDemoModelDescriptors(models: string[], backendId: string): ModelDescriptor[] {
  const lower = backendId.toLowerCase()
  return models.map((id) => {
    const idL = id.toLowerCase()
    if (idL.includes('claude')) {
      return {
        id,
        display_name: id,
        context_window: 200_000,
        max_output_tokens: 16_384,
        supports_tools: true,
        supports_vision: true,
        effort_spec: { kind: 'levels', values: ['off', 'budget_4k', 'budget_16k', 'budget_32k', 'budget_64k'], default_value: 'budget_16k' },
      }
    }
    if (idL.includes('gpt-5') || idL.includes('codex') || lower.includes('codex')) {
      return {
        id,
        display_name: id,
        context_window: 256_000,
        max_output_tokens: 32_768,
        supports_tools: true,
        supports_vision: true,
        effort_spec: { kind: 'levels', values: ['minimal', 'low', 'medium', 'high', 'xhigh'], default_value: 'medium' },
      }
    }
    if (idL.includes('gemini')) {
      return {
        id,
        display_name: id,
        context_window: 1_000_000,
        max_output_tokens: 16_384,
        supports_tools: true,
        supports_vision: true,
        effort_spec: { kind: 'levels', values: ['off', 'low', 'medium', 'high', 'dynamic'], default_value: 'dynamic' },
      }
    }
    if (idL.includes('deepseek')) {
      return {
        id,
        display_name: id,
        context_window: 128_000,
        max_output_tokens: 8_192,
        supports_tools: true,
        supports_vision: false,
        effort_spec: { kind: 'levels', values: ['off', 'on'], default_value: 'on' },
      }
    }
    return {
      id,
      display_name: id,
      context_window: 128_000,
      max_output_tokens: 8_192,
      supports_tools: true,
      supports_vision: false,
      effort_spec: { kind: 'unsupported' },
    }
  })
}

export interface DemoWorkspaceFile {
  rel_path: string
  content_utf8: string
  sha256: string
  git_status?: string | null
}

/** Deterministic lightweight 64-hex hash for demo workspace CAS checks (non-cryptographic demo only). */
export function demoSha256Hex(text: string): string {
  let h1 = 0xdeadbeef
  let h2 = 0x41c6ce57
  for (let i = 0; i < text.length; i += 1) {
    const ch = text.charCodeAt(i)
    h1 = Math.imul(h1 ^ ch, 2654435761)
    h2 = Math.imul(h2 ^ ch, 1597334677)
  }
  const part = (n: number) => (n >>> 0).toString(16).padStart(8, '0')
  return `${part(h1)}${part(h2)}${part(h1 ^ 0x9e3779b9)}${part(h2 ^ 0x85ebca6b)}`.repeat(2).slice(0, 64)
}

export function makeDemoWorkspaceFiles(): DemoWorkspaceFile[] {
  const files: { rel_path: string; content_utf8: string; git_status?: string | null }[] = [
    {
      rel_path: 'README.md',
      content_utf8: '# Hexagon Workspace\n\nWave 3 production frontend wired to hex-daemon.\n',
      git_status: null,
    },
    {
      rel_path: 'src/transport/client.ts',
      content_utf8: '// Typed transport contract\nexport const PROTOCOL_READY = true\n',
      git_status: 'M',
    },
    {
      rel_path: 'src/components/AppShell.tsx',
      content_utf8: 'export function AppShell() {\n  return <main>Hexagon</main>\n}\n',
      git_status: 'M',
    },
    {
      rel_path: 'Cargo.toml',
      content_utf8: '[workspace]\nmembers = ["crates/hex-core", "crates/hex-daemon"]\n',
      git_status: null,
    },
  ]
  return files.map((f) => ({ ...f, sha256: demoSha256Hex(f.content_utf8) }))
}

export function makeDemoTurnDiff(sessionId: string, now: number): TurnDiffSnapshot {
  return {
    session_id: sessionId,
    turn_id: 'turn-demo-diff-1',
    checkpoint_available: true,
    total_added_lines: 4,
    total_removed_lines: 2,
    generated_at_ms: now,
    files: [
      {
        relative_path: 'src/transport/client.ts',
        added_lines: 4,
        removed_lines: 2,
        binary: false,
        current_sha256: demoSha256Hex('demo-diff:src/transport/client.ts:v1'),
        hunks: [
          {
            hunk_id: 'hunk-1',
            header: '@@ -1,3 +1,5 @@',
            lines: [
              { kind: 'context', old_line: 1, new_line: 1, text: '// Typed transport contract' },
              { kind: 'removed', old_line: 2, new_line: null, text: 'export const PROTOCOL_READY = false' },
              { kind: 'added', old_line: null, new_line: 2, text: 'export const PROTOCOL_READY = true' },
              { kind: 'added', old_line: null, new_line: 3, text: 'export const WAVE_VERSION = 3' },
            ],
          },
          {
            hunk_id: 'hunk-2',
            header: '@@ -12,2 +14,4 @@',
            lines: [
              { kind: 'context', old_line: 12, new_line: 14, text: 'export const DEFAULT_TIMEOUT_MS = 10_000' },
              { kind: 'removed', old_line: 13, new_line: null, text: 'export const STEER_ENABLED = false' },
              { kind: 'added', old_line: null, new_line: 15, text: 'export const STEER_ENABLED = true' },
              { kind: 'added', old_line: null, new_line: 16, text: 'export const DIFF_ANNOTATIONS = true' },
            ],
          },
        ],
      },
    ],
  }
}

const DEMO_STEER_CAPABILITY_BY_BACKEND: Record<string, SteerCapability> = {
  'anthropic-api': 'active_tool_boundary',
  'codex-acp': 'overlapping_prompt',
  'claude-code': 'cancel_and_requeue',
  'gemini-cli': 'cancel_and_requeue',
  'opencode-cli': 'unsupported',
}

export function applyDemoDispatchReadiness(
  backends: AgentBackendStatus[],
  mode: NativeExecutionMode,
): void {
  for (const backend of backends) {
    if (
      backend.backend_id === 'offline-demo' ||
      backend.backend_id === 'offline/backup' ||
      backend.backend_id === 'demo'
    ) {
      backend.dispatch_readiness = 'ready_demo'
      continue
    }
    if (backend.ui_status.primary === 'not_installed') {
      backend.dispatch_readiness = 'not_installed'
    } else if (backend.ui_status.primary === 'quota_exhausted') {
      backend.dispatch_readiness = 'quota_exhausted'
    } else if (backend.ui_status.primary === 'unauthenticated') {
      backend.dispatch_readiness = 'needs_login'
    } else if (backend.kind === 'direct_llm') {
      backend.dispatch_readiness = 'ready_relay'
    } else if (mode === 'tier2_local_login_direct') {
      backend.dispatch_readiness = 'ready_direct'
    } else if (backend.credential_handle_id) {
      backend.dispatch_readiness = 'ready_relay'
    } else {
      backend.dispatch_readiness = 'needs_direct_or_relay'
    }
  }
}

export function applyDemoSteerCapabilityDefaults(backends: AgentBackendStatus[]): void {
  for (const backend of backends) {
    if (backend.steer_capability === undefined) {
      backend.steer_capability = DEMO_STEER_CAPABILITY_BY_BACKEND[backend.backend_id] ?? 'unsupported'
    }
  }
}

export const DEMO_PROMPT_CACHE_SAMPLE = {
  cache_hit_rate_bps: 8420,
  cache_read_tokens: 10_400,
  cache_creation_tokens: 600,
  cache_regression_warning: false,
} as const

export function applyDemoPromptCacheDefaults(
  sessions: Map<SessionId, CanonicalSessionSnapshot>,
): void {
  for (const snap of sessions.values()) {
    if (snap.context_usage && snap.context_usage.cache_hit_rate_bps === undefined) {
      snap.context_usage = { ...snap.context_usage, ...DEMO_PROMPT_CACHE_SAMPLE }
    }
  }
}
