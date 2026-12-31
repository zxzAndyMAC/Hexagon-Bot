// Agent 确定色：agent id 哈希 → c1–c8 色号（foundations §1.5）。头像底色与用量图表共用，
// 保证同一 Agent 在时间线/团队/图表里颜色一致。

function hashHue(s: string): number {
  let h = 0
  for (let i = 0; i < s.length; i++) h = (h * 31 + s.charCodeAt(i)) >>> 0
  // 黄金角扩散：a0/a1 这类相邻 id 的哈希只差 1，直接 %360 全撞色；
  // ×137.508° 后相邻输入错开约三分之一色环。
  return (h * 137.508) % 360
}

/** 规范 foundations §1.5：头像只用 c1–c8 八色（`--agent-c{n}`），按哈希扩散取号。
 *  票 15：旧连续 HSL 的 agentColor 随旧 Avatar（components/Avatar.tsx）一起删除。 */
export const agentSwatch = (agentId: string): number =>
  (Math.floor(hashHue(agentId) / 45) % 8) + 1

/** 图表里的 Agent 确定色（票 12：消费榜单条 / 每 Agent 最近使用的线）：c1–c8 写成字面量，token 守门能对账。 */
const AGENT_VARS = [
  'var(--agent-c1)', 'var(--agent-c2)', 'var(--agent-c3)', 'var(--agent-c4)',
  'var(--agent-c5)', 'var(--agent-c6)', 'var(--agent-c7)', 'var(--agent-c8)',
] as const
export const agentVar = (agentId: string): string => AGENT_VARS[agentSwatch(agentId) - 1]

const VALID_CSS_VAR_RE = /^var\(--[\w-]+\)$/
const SHORT_SWATCH_RE = /^(?:--agent-)?c([1-8])$/i

/**
 * V412 §13B: Normalizes `c1..c8`, `--agent-c1..c8`, a valid CSS custom-property expression,
 * or an arbitrary agent id hash to a guaranteed CSS variable reference — NEVER bare digits.
 */
export function resolveAgentColorVar(
  tokenOrId: string | null | undefined,
  fallbackId?: string,
): string {
  const trimmed = tokenOrId?.trim() ?? ''
  if (trimmed) {
    if (VALID_CSS_VAR_RE.test(trimmed)) return trimmed
    const shortMatch = SHORT_SWATCH_RE.exec(trimmed)
    if (shortMatch) return AGENT_VARS[Number(shortMatch[1]) - 1]
    return agentVar(trimmed)
  }
  return agentVar(fallbackId?.trim() || 'agent')
}

/**
 * V412 §13B: WCAG AA light+dark letter-avatar background (`>= 5.97:1` light, `>= 6.91:1` dark)
 * using only existing semantic tokens (`--agent-c1..c8` + always-dark `--tooltip-bg`).
 */
export function agentAvatarBg(
  tokenOrId: string | null | undefined,
  fallbackId?: string,
): string {
  return `color-mix(in oklch, ${resolveAgentColorVar(tokenOrId, fallbackId)} 62%, var(--tooltip-bg))`
}
