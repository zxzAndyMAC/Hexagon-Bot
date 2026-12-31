// V412 §12 Regression Suite (INV-V412-SEC12-01..08):
// Passive inline hiring suggestion detector strict source separation, active-segment isolation,
// 7-locale support, fail-closed assistant recommendation gates, and 6-hop ChatView -> HiringDrawer flow.
// @vitest-environment happy-dom
import { act, type ReactElement } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import type { HiringSessionView, TimelineEntry } from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { detectPassiveHiringSuggestion } from '@/lib/hiringHelpers'
import { detectPassiveHiringSuggestion as detectDirect } from '@/lib/passiveHiringDetector'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport/demoTransport'
import { TooltipProvider } from '@/components/ui/tooltip'
import { ChatView } from '@/components/views/ChatView'
import { HiringDrawer } from '@/components/hiring/HiringDrawer'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let container: HTMLDivElement | null = null

async function mountNode(node: ReactElement): Promise<HTMLDivElement> {
  if (!container) {
    container = document.createElement('div')
    document.body.appendChild(container)
  }
  if (!root) {
    root = createRoot(container)
  }
  await act(async () => {
    root!.render(<TooltipProvider>{node}</TooltipProvider>)
  })
  return container
}

async function unmountNode() {
  if (root) {
    await act(async () => {
      root!.unmount()
    })
    root = null
  }
  if (container) {
    container.remove()
    container = null
  }
}

function mkUser(seq: number, text: string, sessionId = 's-sec12'): TimelineEntry {
  return {
    seq,
    session_id: sessionId,
    timestamp_ms: 1765700000000 + seq * 1000,
    kind: { kind: 'user_message', text, attachments: [], mentions: [] },
  }
}

function mkAssistant(seq: number, text: string, sessionId = 's-sec12'): TimelineEntry {
  return {
    seq,
    session_id: sessionId,
    timestamp_ms: 1765700000000 + seq * 1000,
    kind: {
      kind: 'assistant_message',
      bot_id: 'bot-architect',
      turn_id: `t-${seq}`,
      attempt_epoch: 1,
      backend_id: 'agy',
      model_id: 'gemini-4-neon',
      text,
      reasoning_summary: null,
      tool_receipts: [],
    },
  }
}

function mkEpochDivider(seq: number, epochNo: number, sessionId = 's-sec12'): TimelineEntry {
  return {
    seq,
    session_id: sessionId,
    timestamp_ms: 1765700000000 + seq * 1000,
    kind: {
      kind: 'context_epoch_divider',
      rotation_id: `rot-${seq}`,
      scope: { kind: 'whole_room' },
      epoch_no: epochNo,
    },
  }
}

beforeEach(async () => {
  await act(async () => {
    await i18n.changeLanguage('zh-CN')
  })
})

afterEach(async () => {
  await unmountNode()
})

describe('V412 §12: Passive Hiring Suggestion Detector (INV-V412-SEC12-01..07)', () => {
  it('re-exports detectPassiveHiringSuggestion identically from hiringHelpers and passiveHiringDetector', () => {
    expect(detectPassiveHiringSuggestion).toBe(detectDirect)
  })

  it('INV-V412-SEC12-01: exact repro captures user drawing-teacher intent and never hijacks assistant trailing clause', () => {
    const entries: TimelineEntry[] = [
      mkUser(8, '我想招一位教画画的老师。'),
      mkAssistant(
        9,
        '我先确认授课对象和上课方式，方便把招聘要求写得更具体。请问是面向儿童还是成人？线上还是线下？',
      ),
    ]
    const detected = detectPassiveHiringSuggestion(entries)
    expect(detected).not.toBeNull()
    expect(detected!.sourceSeq).toBe(8)
    expect(detected!.customTitle).toBe('教画画的老师')
    expect(detected!.roleIntent).toBe('我想招一位教画画的老师。')
    expect(detected!.roleIntent).not.toContain('要求写得更具体')
    expect(detected!.customTitle).not.toContain('要求写得更具体')
  })

  it('INV-V412-SEC12-02: assistant follow-ups and hiring meta-discussions with security/frontend mentions return null', () => {
    const cases: TimelineEntry[][] = [
      [
        mkUser(1, '招聘流程怎么写比较清晰？'),
        mkAssistant(2, '一份完整的招聘要求需要写明岗位职责、前端或安全经验与面试轮次。'),
      ],
      [
        mkUser(1, '帮我梳理一份招聘制度模板'),
        mkAssistant(2, '建议先明确招聘标准，再补充安全和前端考核项。'),
      ],
      [
        mkUser(1, 'How should we structure our hiring process and interview rubric?'),
        mkAssistant(
          2,
          'Make sure the hiring rubric evaluates security reviews, frontend craft, and QA rigor consistently.',
        ),
      ],
      [
        mkUser(1, '面试官平时应该怎么写招聘 JD？'),
        mkAssistant(2, '把招聘要求写得更具体，涵盖测试验收、安全审计与架构能力。'),
      ],
      [
        mkUser(1, 'Can you review this recruitment policy draft?'),
        mkAssistant(
          2,
          'Your hiring policy looks solid; you might expand the section covering frontend and security guidelines.',
        ),
      ],
    ]
    for (const transcript of cases) {
      expect(detectPassiveHiringSuggestion(transcript)).toBeNull()
    }
  })

  it('INV-V412-SEC12-03: assistant proactive recommendations emit clean roleIntent only and fail closed without role head', () => {
    const zhRec = detectPassiveHiringSuggestion([
      mkUser(1, '最近上线后回归缺陷变多了，大家都很累。'),
      mkAssistant(
        2,
        '从现状看手工回归覆盖率偏低，建议增补一名测试工程师负责自动化验收和发布前检查，这样可以大幅降低线上风险。',
      ),
    ])
    expect(zhRec).not.toBeNull()
    expect(zhRec!.sourceSeq).toBe(2)
    expect(zhRec!.roleTitleKey).toBe('hiring.suggestQaTitle')
    expect(zhRec!.roleIntent).toBe('测试工程师')
    expect(zhRec!.customSummary ?? null).toBeNull()

    const enRec = detectPassiveHiringSuggestion([
      mkUser(3, 'Our slide decks and illustrations look inconsistent lately.'),
      mkAssistant(
        4,
        'Given the growing scope, I recommend hiring a dedicated visual designer to unify brand aesthetics across decks.',
      ),
    ])
    expect(enRec).not.toBeNull()
    expect(enRec!.sourceSeq).toBe(4)
    expect(enRec!.customTitle).toBe('visual designer')
    expect(enRec!.roleIntent).toBe('visual designer')
    expect(enRec!.customSummary).toBeNull()
    expect(enRec!.roleIntent).not.toContain('Given the growing scope')

    const nonRoleClause = detectPassiveHiringSuggestion([
      mkUser(5, '这份方案还有哪里要补充？'),
      mkAssistant(6, '建议增补一个要求写得更具体。'),
    ])
    expect(nonRoleClause).toBeNull()
  })

  it('INV-V412-SEC12-04: accurately detects hiring intent across all 7 repository locales', () => {
    const localeCases: Array<{ locale: string; text: string; expectedTitleContains: string }> = [
      { locale: 'zh-CN', text: '我想招一位教画画的老师。', expectedTitleContains: '教画画的老师' },
      { locale: 'zh-TW', text: '我想徵聘一位教畫畫的老師。', expectedTitleContains: '教畫畫的老師' },
      { locale: 'en', text: 'I want to hire a drawing teacher for weekend classes.', expectedTitleContains: 'drawing teacher' },
      { locale: 'ja', text: '絵を教える先生を1名採用したい。', expectedTitleContains: '絵を教える先生' },
      { locale: 'es', text: 'Quiero contratar a un profesor de dibujo.', expectedTitleContains: 'profesor de dibujo' },
      { locale: 'pt', text: 'Quero contratar um professor de desenho.', expectedTitleContains: 'professor de desenho' },
      { locale: 'fr', text: 'Je veux recruter un professeur de dessin.', expectedTitleContains: 'professeur de dessin' },
    ]
    for (const c of localeCases) {
      const hit = detectPassiveHiringSuggestion([mkUser(10, c.text)])
      expect(hit, `${c.locale}: ${c.text}`).not.toBeNull()
      expect(hit!.sourceSeq).toBe(10)
      expect(hit!.customTitle, `${c.locale} customTitle`).toContain(c.expectedTitleContains)
    }
  })

  it('INV-V412-SEC12-05: rejects code search and non-hiring negative controls cleanly', () => {
    const negatives = [
      '帮我找一个解析 JSON 的函数',
      '帮我找个配置文件路径',
      '请找一个变量定义在哪',
      'Find a config file for ESLint',
      'Search a function named parseToken',
      '招聘流程模板怎么写',
      '招聘制度和审批流程有哪些步骤',
      '今天天气不错，我们继续看日志报错吧',
    ]
    for (const text of negatives) {
      expect(detectPassiveHiringSuggestion([mkUser(12, text)]), text).toBeNull()
    }
  })

  it('INV-V412-SEC12-06: isolates across context_epoch_divider so /new clean segments never revive old suggestions', () => {
    const entries: TimelineEntry[] = [
      mkUser(1, '我想招一位教画画的老师。'),
      mkAssistant(2, '好的，我们来看看具体需求。'),
      mkEpochDivider(3, 2),
      mkUser(4, '帮我总结一下今天的会议纪要。'),
      mkAssistant(5, '好的，以下是会议要点整理。'),
    ]
    expect(detectPassiveHiringSuggestion(entries)).toBeNull()

    const withNewSegmentHire: TimelineEntry[] = [
      ...entries,
      mkUser(6, '另外我想招一名钢琴老师。'),
    ]
    const hit = detectPassiveHiringSuggestion(withNewSegmentHire)
    expect(hit).not.toBeNull()
    expect(hit!.sourceSeq).toBe(6)
    expect(hit!.customTitle).toBe('钢琴老师')
  })

  it('INV-V412-SEC12-07: end-to-end 6-hop flow ChatView -> HiringSuggestionCard -> HiringDrawer (DraftStage & ConflictGate)', async () => {
    const demo = new DemoTransport()
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
    })
    const sid = useAppStore.getState().activeSessionId!
    const existingSnap = useAppStore.getState().snapshots[sid]!

    await act(async () => {
      useAppStore.setState((s) => ({
        activeView: 'chat',
        hiringSession: null,
        hiringEntryContext: null,
        dismissedHiringSuggestionsBySession: {},
        snapshots: {
          ...s.snapshots,
          [sid]: {
            ...existingSnap,
            entries: [
              mkUser(101, '我想招一位教画画的老师。', sid),
              mkAssistant(
                102,
                '我先确认授课对象和上课方式，方便把招聘要求写得更具体。',
                sid,
              ),
            ],
          },
        },
      }))
    })

    const chatEl = await mountNode(<ChatView />)
    const card = chatEl.querySelector('[data-slot="hiring-suggestion-card"]')
    expect(card).not.toBeNull()
    expect(card!.querySelector('[data-hiring-suggestion-title]')?.textContent).toBe('教画画的老师')
    expect(card!.textContent).not.toContain('要求写得更具体')

    await act(async () => {
      card!.querySelector<HTMLButtonElement>('[data-hiring-suggestion-start]')!.click()
    })

    expect(useAppStore.getState().activeView).toBe('hiring')
    expect(useAppStore.getState().hiringEntryContext?.roleIntent).toBe('我想招一位教画画的老师。')
    expect(useAppStore.getState().hiringEntryContext?.roleTitle).toBe('教画画的老师')

    await unmountNode()
    const drawerEl = await mountNode(<HiringDrawer />)
    const textarea = drawerEl.querySelector<HTMLTextAreaElement>('[data-hiring-role-intent-input]')
    expect(textarea).not.toBeNull()
    expect(textarea!.value).toBe('我想招一位教画画的老师。')

    // Also verify HiringConflictGate renders clean '教画画的老师' title when an unfinished draft exists
    const unfinishedDraft: HiringSessionView = {
      hiring_id: 'hire-existing-1',
      state: 'interviewing',
      role_intent: '现有测试岗位',
      workspace_scope_id: null,
      target_group_id: null,
      prestudy_status: { kind: 'skipped_no_workspace' },
      prestudy_summary: null,
      swap_count: 1,
      max_swaps: 8,
      current_candidate: {
        candidate_id: 'cand-1',
        ordinal: 1,
        display_name: '林工',
        color_token: 'c2',
        work_soul_summary: 'QA specialist',
        work_soul_markdown: '# QA',
        recommended_model_id: 'gpt-5',
        recommended_skills: [],
        recommended_mcp_servers: [],
        persona: { enabled: false, calm_mode: false, style_markdown: '', persona_rev: 0 },
      },
      interview_turns: [],
      peer_reviews: [],
      created_at_ms: Date.now() - 60_000,
      updated_at_ms: Date.now(),
      expires_at_ms: Date.now() + 86_400_000,
    }
    await unmountNode()
    await act(async () => {
      useAppStore.setState({
        hiringSession: unfinishedDraft,
        hiringEntryContext: {
          roleIntent: '我想招一位教画画的老师。',
          roleTitle: '教画画的老师',
          sourceSessionId: sid,
          source: 'passive_suggestion',
          workspaceScopeId: null,
          targetGroupId: null,
        },
        refreshActiveHiringSession: async () => unfinishedDraft,
      })
    })
    const conflictEl = await mountNode(<HiringDrawer />)
    const gate = conflictEl.querySelector('[data-slot="hiring-conflict-gate"]')
    expect(gate).not.toBeNull()
    expect(gate!.querySelector('[data-hiring-conflict-incoming]')?.textContent).toContain('教画画的老师')
    expect(gate!.textContent).not.toContain('要求写得更具体')
  })
})
