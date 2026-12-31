// Pure V412 §12 Passive Hiring Suggestion Detector (zero side effects, zero word blacklists).
// Strict source separation: Pass 1 (authoritative user intent) and Pass 2 (assistant proactive
// recommendation only) use completely disjoint grammars and active-segment isolation across `/new`.
import type { TimelineEntry } from '@hexagon/protocol-ts'

export interface PassiveHiringSuggestion {
  roleTitleKey: string
  customTitle?: string | null
  roleIntent: string
  summaryKey: string
  customSummary?: string | null
  suggestedSkills: string[]
  sourceSeq?: number
}

const CODE_SEARCH_FALSE_POSITIVE_RE =
  /(?:找个|找一个|找一名|找一位|查找|搜索|搜尋)[^，。！？,.!?\n;；:：]{0,14}(?:函数|函數|文件|檔案|代码|代碼|配置|接口|介面|变量|變數|日志|日誌|报错|報錯|符号|符號|类名|類名|方法|bug)|\b(?:find|search|look\s+for)\s+(?:a|an|the)\s+(?:[A-Za-z0-9_-]+\s+){0,3}(?:function|file|config|variable|symbol|class|method|log|error|bug)\b/i

const CJK_ROLE_HEAD_RE =
  /(?:师|師|老师|老師|教师|教師|讲师|講師|教授|教练|教練|导师|導師|画师|畫師|画家|畫家|律师|律師|医生|醫生|医师|醫師|会计|會計|翻译|翻譯|编辑|編輯|记者|記者|策划|策劃|导演|導演|编剧|編劇|厨师|廚師|领班|領班|专家|專家|助手|助理|员工|員工|成员|成員|评审|評審|顾问|顧問|架构师|架構師|工程师|工程師|分析师|分析師|设计师|設計師|讲解员|講解員|解说员|解說員|主持人|测试|測試|写手|寫手|专员|專員|经理|經理|总监|總監|主管|运维|運維|文案|客服|运营|運營|研发|研發|开发|開發|审计|審計|管家|秘书|秘書|督导|督導|向导|嚮導|角色|岗位|崗位|人员|人員|人才|担当|擔當|先生|作家|ボット|エージェント|エンジニア|デザイナー|テスター|ライター|マネージャー|アナリスト|コンサルタント|アシスタント|スペシャリスト|レビュアー|インストラクター|コーチ|スタッフ|メンバー|開発者|設計者|担当者|編集者|翻訳者|執筆者|研究者|指導者|\bbot\b|\bagent\b)/i

const LATIN_ROLE_HEAD_RE =
  /(?<![A-Za-zÀ-ÿ])(?:teacher|tutor|instructor|coach|mentor|trainer|professor|educator|artist|painter|illustrator|designer|architect|engineer|developer|programmer|coder|reviewer|auditor|specialist|expert|consultant|advisor|analyst|scientist|researcher|writer|copywriter|editor|translator|journalist|manager|director|lead|leader|coordinator|operator|administrator|ops|devops|sre|tester|qa|support|assistant|helper|guide|host|narrator|moderator|recruiter|lawyer|attorney|doctor|accountant|planner|strategist|marketer|role|bot|agent|profesor(?:a)?|maestro|maestra|docente|entrenador(?:a)?|diseñador(?:a)?|ingeniero|ingeniera|desarrollador(?:a)?|revisor(?:a)?|especialista|experto|experta|consultor(?:a)?|analista|redactor(?:a)?|escritor(?:a)?|gerente|asistente|professeur|enseignant(?:e)?|formateur|formatrice|concepteur|conceptrice|ingénieur(?:e)?|développeur|développeuse|spécialiste|expert(?:e)?|rédacteur|rédactrice|responsable|assistant(?:e)?|engenheiro|engenheira|desenvolvedor(?:a)?|redator(?:a)?|assistente|instrutor(?:a)?|artista|pintor(?:a)?)(?![A-Za-zÀ-ÿ])/i

const INVALID_CLAUSE_PREDICATE_RE =
  /(?:得更|写得|寫得|说得|說得|做得|变得|變得|怎么|怎麼|如何|为什么|為什麼|是否|能不能|要不要|哪些|什么叫|什麼叫|先确认|先確認)|\b(?:how\s+to|what\s+is|should\s+be|more\s+specific|write\s+down|confirm\s+first)\b/i

const PURE_META_NOUN_END_RE =
  /(?:流程|要求|标准|標準|规范|規範|模板|制度|清单|清單|方案|说明|說明|简历|簡歷|描述|步骤|步驟|问题|問題|细节|細節|条件|條件|プロセス|手順|要件|テンプレート)$|(?<![A-Za-zÀ-ÿ])(?:process|workflow|template|requirements?|guidelines?|checklist|rubric|criteria|policy|steps?|procedure|description|jd|proceso|requisitos|plantilla|processo|processus|exigences|modèle)$/i

// Gate 1 (Pass 2 suppression): user is discussing hiring/recruitment process meta-topics without requesting a hire.
const USER_HIRING_META_DISCUSSION_RE =
  /(?:招聘|招募|徵聘|徵才|面试|面試|雇佣|僱傭|岗位|崗位|职位|職位|简历|簡歷|採用|募集|\bjd\b|\bhiring\b|\brecruit(?:ing|ment)?\b|\binterview(?:ing)?\b|\bjob\s+description\b|\bcontrataci[oó]n\b|\brecrutement\b|\bcontrata[çc][aã]o\b)/i

const QA_HIRING_RE = /\b(?:qa|test(?:ing|er)?|regression|e2e|quality\s+assurance)\b|测试|測試|回归|回歸|质检|質檢|验收|驗收|テスト/i
const FRONTEND_HIRING_RE = /\b(?:ui|ux|css|frontend|react)\b|前端|フロントエンド/i
const RUST_SECURITY_HIRING_RE = /\b(?:rust|audio|security)\b|音频|音頻|安全|資安|セキュリティ/i

interface CoupledRoleRule {
  pattern: RegExp
  requireRoleHead: boolean
  isCjk?: boolean
  isJa?: boolean
}

// Pass 1 (authoritative user intent) — strictly coupled trigger + extractor per pattern across 7 locales.
const USER_ROLE_RULES: readonly CoupledRoleRule[] = [
  // CJK (zh-CN / zh-TW): explicit hire verb + mandatory quantifier -> allows open occupation phrases.
  {
    pattern:
      /(?:招(?:聘|募)?|徵(?:聘|才)?|雇(?:佣)?|僱(?:傭)?|面试|面試|增补|增補|补|補|缺)\s*(?:一?[个個位名])\s*([^，。！？,.!?\n;；:：]{2,28})/u,
    requireRoleHead: false,
    isCjk: true,
  },
  // CJK (zh-CN / zh-TW): bare hire verb without quantifier -> must anchor to a role head.
  {
    pattern: /(?:招聘|招募|徵聘|徵才|雇佣|僱傭|增补|增補)\s*([^，。！？,.!?\n;；:：]{2,28})/u,
    requireRoleHead: true,
    isCjk: true,
  },
  // CJK (zh-CN / zh-TW): generic verb (找/请/配/建) + quantifier -> must anchor to a role head.
  {
    pattern: /(?:找|请|請|配|新建|建)\s*(?:一?[个個位名])\s*([^，。！？,.!?\n;；:：]{2,28})/u,
    requireRoleHead: true,
    isCjk: true,
  },
  // Japanese (ja): SOV explicit hire/add verb with quantifier -> open occupation allowed.
  {
    pattern: /([^、。！？,.!?\n;；:：]{2,28})を\s*(?:(?:一|1)[人名]|一人|一名)\s*(?:採用|募集|雇|増員|追加|面接)/u,
    requireRoleHead: false,
    isJa: true,
  },
  // Japanese (ja): SOV bare hire verb without quantifier -> must anchor to a role head.
  {
    pattern: /([^、。！？,.!?\n;；:：]{2,28})を\s*(?:採用|募集|雇(?:い|う|って|いたい)|増員|追加|面接)/u,
    requireRoleHead: true,
    isJa: true,
  },
  // English (en): explicit hire verb + article -> open occupation allowed.
  {
    pattern:
      /\b(?:hire|hiring|recruit|recruiting|interview|interviewing|onboard|onboarding)\s+(?:a|an)\s+(?:dedicated\s+|new\s+)?([A-Za-z0-9][A-Za-z0-9 &/_-]{1,42}?)(?=\s+(?:on|for|to|who|that|with|in)\b|[.,!?;:\n]|$)/i,
    requireRoleHead: false,
  },
  // English (en): generic need/want/missing + article -> must anchor to a role head.
  {
    pattern:
      /\b(?:need|want|missing|looking\s+for)\s+(?:a|an)\s+(?:dedicated\s+|new\s+)?([A-Za-z0-9][A-Za-z0-9 &/_-]{1,42}?)(?=\s+(?:on|for|to|who|that|with|in)\b|[.,!?;:\n]|$)/i,
    requireRoleHead: true,
  },
  // Spanish (es): explicit hire verb + article -> open occupation allowed.
  {
    pattern:
      /\b(?:contratar|reclutar|entrevistar|incorporar|sumar)\s+(?:a\s+)?(?:un|una)\s+([A-Za-zÀ-ÿ0-9][A-Za-zÀ-ÿ0-9 &/_-]{1,42}?)(?=\s+(?:para|que|con|en)\b|[.,!?;:\n]|$)/i,
    requireRoleHead: false,
  },
  // Spanish (es): generic need/seek + article -> must anchor to a role head.
  {
    pattern:
      /\b(?:necesitamos|buscamos|queremos|falta)\s+(?:a\s+)?(?:un|una)\s+([A-Za-zÀ-ÿ0-9][A-Za-zÀ-ÿ0-9 &/_-]{1,42}?)(?=\s+(?:para|que|con|en)\b|[.,!?;:\n]|$)/i,
    requireRoleHead: true,
  },
  // Portuguese (pt): explicit hire verb + article -> open occupation allowed.
  {
    pattern:
      /\b(?:contratar|contratando|recrutar|entrevistar|adicionar)\s+(?:um|uma)\s+([A-Za-zÀ-ÿ0-9][A-Za-zÀ-ÿ0-9 &/_-]{1,42}?)(?=\s+(?:para|que|com|no|na|em)\b|[.,!?;:\n]|$)/i,
    requireRoleHead: false,
  },
  // Portuguese (pt): generic need/seek + article -> must anchor to a role head.
  {
    pattern:
      /\b(?:precisamos\s+de|precisamos|buscamos|queremos|falta)\s+(?:um|uma)\s+([A-Za-zÀ-ÿ0-9][A-Za-zÀ-ÿ0-9 &/_-]{1,42}?)(?=\s+(?:para|que|com|no|na|em)\b|[.,!?;:\n]|$)/i,
    requireRoleHead: true,
  },
  // French (fr): explicit hire verb + article -> open occupation allowed.
  {
    pattern:
      /\b(?:recruter|embaucher|engager|interviewer|ajouter)\s+(?:un|une)\s+([A-Za-zÀ-ÿ0-9][A-Za-zÀ-ÿ0-9' &/_-]{1,42}?)(?=\s+(?:pour|qui|avec|dans|sur)\b|[.,!?;:\n]|$)/i,
    requireRoleHead: false,
  },
  // French (fr): generic need/seek + article -> must anchor to a role head.
  {
    pattern:
      /\b(?:besoin\s+d'|cherchons|cherche|voulons|manque)\s*(?:un|une)\s+([A-Za-zÀ-ÿ0-9][A-Za-zÀ-ÿ0-9' &/_-]{1,42}?)(?=\s+(?:pour|qui|avec|dans|sur)\b|[.,!?;:\n]|$)/i,
    requireRoleHead: true,
  },
]

const USER_OPEN_GAP_INQUIRY_RE = /(?:还缺什么角色|還缺什麼角色|\bmissing\s+role\b)/i

// Pass 2 (assistant proactive recommendation ONLY) — disjoint grammar requiring explicit
// recommendation verb + hire/add verb + quantifier, ALWAYS validated with requireRoleHead: true.
const ASSISTANT_RECOMMEND_RULES: readonly CoupledRoleRule[] = [
  {
    pattern:
      /(?:建议|建議|推荐|推薦|可以考虑|可以考慮|不妨)\s*(?:再|先|单独|單獨|专门|專門)?\s*(?:增补|增補|招聘|招募|招|引入|新增|加入|补充|補充|配置|配|雇|僱)\s*(?:一?[个個位名])\s*([^，。！？,.!?\n;；:：]{2,28})/u,
    requireRoleHead: true,
    isCjk: true,
  },
  {
    pattern:
      /\b(?:recommend|suggest|advise|propose)\s+(?:hiring|recruiting|adding|bringing\s+on|onboarding)\s+(?:a|an)\s+(?:dedicated\s+|new\s+)?([A-Za-z0-9][A-Za-z0-9 &/_-]{1,42}?)(?=\s+(?:on|for|to|who|that|with|in)\b|[.,!?;:\n]|$)/i,
    requireRoleHead: true,
  },
  {
    pattern:
      /\b(?:would\s+recommend|strongly\s+recommend)\s+(?:to\s+)?(?:hire|recruit|add)\s+(?:a|an)\s+(?:dedicated\s+|new\s+)?([A-Za-z0-9][A-Za-z0-9 &/_-]{1,42}?)(?=\s+(?:on|for|to|who|that|with|in)\b|[.,!?;:\n]|$)/i,
    requireRoleHead: true,
  },
  {
    pattern:
      /([^、。！？,.!?\n;；:：]{2,28})を\s*(?:(?:一|1)[人名]|一人|一名)\s*(?:採用|募集|追加|増員)(?:する(?:こと)?をおすすめ|することを推奨|するのがよい|を提案)/u,
    requireRoleHead: true,
    isJa: true,
  },
  {
    pattern:
      /\b(?:recomiendo|sugiero|propongo|aconsejo)\s+(?:contratar|reclutar|incorporar|añadir|sumar)\s+(?:a\s+)?(?:un|una)\s+([A-Za-zÀ-ÿ0-9][A-Za-zÀ-ÿ0-9 &/_-]{1,42}?)(?=\s+(?:para|que|con|en)\b|[.,!?;:\n]|$)/i,
    requireRoleHead: true,
  },
  {
    pattern:
      /\b(?:recomendo|sugiro|proponho|aconselho)\s+(?:contratar|recrutar|adicionar|incluir)\s+(?:um|uma)\s+([A-Za-zÀ-ÿ0-9][A-Za-zÀ-ÿ0-9 &/_-]{1,42}?)(?=\s+(?:para|que|com|no|na|em)\b|[.,!?;:\n]|$)/i,
    requireRoleHead: true,
  },
  {
    pattern:
      /\b(?:recommande|suggère|propose|conseille)\s+de\s+(?:recruter|embaucher|ajouter|intégrer)\s+(?:un|une)\s+([A-Za-zÀ-ÿ0-9][A-Za-zÀ-ÿ0-9' &/_-]{1,42}?)(?=\s+(?:pour|qui|avec|dans|sur)\b|[.,!?;:\n]|$)/i,
    requireRoleHead: true,
  },
]

function hasRoleHead(candidate: string): boolean {
  return CJK_ROLE_HEAD_RE.test(candidate) || LATIN_ROLE_HEAD_RE.test(candidate)
}

function cleanRoleCandidate(raw: string, rule: CoupledRoleRule): string {
  let cleaned = raw.trim()
  if (rule.isCjk) {
    cleaned = cleaned
      .replace(/^(?:专门|專門|专业|專業|懂|负责|負責|做)\s*/, '')
      .replace(/(?:来.*|來.*|负责.*|負責.*|帮忙.*|幫忙.*|帮我.*|幫我.*|吧|吗|嗎|呢)$/, '')
      .trim()
  } else if (rule.isJa) {
    cleaned = cleaned
      .replace(/^(?:私は|僕は|チームに|新しく|専任の|専門の)\s*/, '')
      .trim()
  } else {
    cleaned = cleaned.replace(/^(?:dedicated|new|experienced|senior|junior)\s+/i, '').trim()
  }
  return cleaned
}

function isValidRoleCandidate(candidate: string, requireRoleHead: boolean, isCjkOrJa: boolean): boolean {
  const maxLen = isCjkOrJa ? 24 : 42
  if (candidate.length < 2 || candidate.length > maxLen) return false
  if (INVALID_CLAUSE_PREDICATE_RE.test(candidate)) return false
  if (PURE_META_NOUN_END_RE.test(candidate)) return false
  if (requireRoleHead && !hasRoleHead(candidate)) return false
  return true
}

function matchCoupledRole(text: string, rules: readonly CoupledRoleRule[]): string | null {
  for (const rule of rules) {
    const match = rule.pattern.exec(text)
    if (!match?.[1]) continue
    const candidate = cleanRoleCandidate(match[1], rule)
    if (isValidRoleCandidate(candidate, rule.requireRoleHead, Boolean(rule.isCjk || rule.isJa))) {
      return candidate
    }
  }
  return null
}

function classifyHiringCandidate(
  compact: string,
  namedRole: string | null,
  fromAssistant: boolean,
): PassiveHiringSuggestion | null {
  if (fromAssistant && !namedRole) return null
  // When fromAssistant is true, inspect ONLY verified namedRole (never raw assistant body).
  const roleTextForDomain = fromAssistant ? namedRole! : (namedRole ?? compact)
  const roleIntent = fromAssistant ? namedRole! : compact

  if (RUST_SECURITY_HIRING_RE.test(roleTextForDomain)) {
    return {
      roleTitleKey: 'hiring.suggestRustTitle',
      roleIntent: roleIntent || 'Rust security reviewer',
      summaryKey: 'hiring.suggestRustSummary',
      suggestedSkills: ['rust-audit', 'security-review'],
    }
  }
  if (FRONTEND_HIRING_RE.test(roleTextForDomain)) {
    return {
      roleTitleKey: 'hiring.suggestFrontendTitle',
      roleIntent: roleIntent || 'Frontend specialist',
      summaryKey: 'hiring.suggestFrontendSummary',
      suggestedSkills: ['design-tokens', 'a11y-check'],
    }
  }
  if (QA_HIRING_RE.test(roleTextForDomain)) {
    return {
      roleTitleKey: 'hiring.suggestQaTitle',
      roleIntent: roleIntent || 'QA regression reviewer',
      summaryKey: 'hiring.suggestQaSummary',
      suggestedSkills: ['test-matrix', 'regression-audit'],
    }
  }
  if (namedRole) {
    return {
      roleTitleKey: 'hiring.suggestCustomTitle',
      customTitle: namedRole,
      roleIntent: fromAssistant ? namedRole : compact,
      summaryKey: 'hiring.suggestCustomSummary',
      customSummary: fromAssistant ? null : compact,
      suggestedSkills: [],
    }
  }
  return {
    roleTitleKey: 'hiring.suggestCustomTitle',
    customTitle: null,
    roleIntent: compact,
    summaryKey: 'hiring.suggestCustomSummary',
    customSummary: compact,
    suggestedSkills: [],
  }
}

export function detectPassiveHiringSuggestion(
  entries: readonly TimelineEntry[],
): PassiveHiringSuggestion | null {
  if (entries.length === 0) return null

  // Active segment isolation (fixes F5): never leak across `/new` (`context_epoch_divider`).
  let segmentStart = 0
  for (let i = entries.length - 1; i >= 0; i -= 1) {
    if (entries[i].kind.kind === 'context_epoch_divider') {
      segmentStart = i + 1
      break
    }
  }
  const recent = entries.slice(segmentStart).slice(-6)
  if (recent.length === 0) return null

  // Pass 1 (authoritative): scan `user_message` entries first.
  let latestUserText: string | null = null
  for (let i = recent.length - 1; i >= 0; i -= 1) {
    const entry = recent[i]
    if (entry.kind.kind !== 'user_message') continue
    const text = entry.kind.text.trim()
    if (!text) continue
    if (latestUserText === null) latestUserText = text
    if (CODE_SEARCH_FALSE_POSITIVE_RE.test(text)) continue
    const namedRole = matchCoupledRole(text, USER_ROLE_RULES)
    const isOpenGapInquiry = !namedRole && USER_OPEN_GAP_INQUIRY_RE.test(text)
    if (!namedRole && !isOpenGapInquiry) continue
    const compact = text.replace(/\s+/g, ' ').slice(0, 180)
    const matched = classifyHiringCandidate(compact, namedRole, false)
    if (matched) return { ...matched, sourceSeq: entry.seq }
  }

  // Pass 2 Gate 1: suppress assistant fallback when the latest active user message is a hiring/process meta-discussion.
  if (latestUserText && USER_HIRING_META_DISCUSSION_RE.test(latestUserText)) {
    return null
  }

  // Pass 2 (proactive assistant recommendation ONLY, strict 3-gate fail-closed).
  for (let i = recent.length - 1; i >= 0; i -= 1) {
    const entry = recent[i]
    if (entry.kind.kind !== 'assistant_message') continue
    const text = entry.kind.text.trim()
    if (!text || CODE_SEARCH_FALSE_POSITIVE_RE.test(text)) continue
    const namedRole = matchCoupledRole(text, ASSISTANT_RECOMMEND_RULES)
    if (!namedRole) continue
    const compact = text.replace(/\s+/g, ' ').slice(0, 180)
    const matched = classifyHiringCandidate(compact, namedRole, true)
    if (matched) return { ...matched, sourceSeq: entry.seq }
  }

  return null
}
