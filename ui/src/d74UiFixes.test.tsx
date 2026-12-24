// D74/D75 UI Regression Suite (D74-1 + D75 wire INV-D68-01 / display-only sanitization / D74-2 / D74-4)
// 1. D74-1 / D75: Wire INV-D68-01 integrity (verbatim selectedText & link-only fallbackText preserving \n\n, - , **)
//    + display-only formatReplyExcerptForDisplay in QuickReplyBar & ChatMessageItem [data-slot="quoted-reply"]
//    + flex min-w-0 / max-w-full / overflow-hidden / line-clamp-2 / break-words / [overflow-wrap:anywhere] guards.
// 2. D74-2: Pre-opened IdeEditorPane event-driven 150ms debounced auto-refresh on resolveToolApproval
//    (approved_once/approved_session, NOT rejected), mid-turn write_or_command_card tool_event,
//    turn_completed/turn_failed/turn_cancelled, burst coalescing, expanded subdirs, draft preservation,
//    unmounted 0-RPC guarantee, and unauthorized/silent error suppression.
// 3. D74-4: Single red card deduplication for both no-card legacy and D74-backend outcome_unknown timelines,
//    smooth scroll to session-inline-error when deduped without tool card (0 no-card toast),
//    and reloaded historical SystemNotice Inspect button jumping to & expanding outcome_unknown tool card.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  CanonicalSessionSnapshot,
  CommandRequest,
  ErrorCode,
  QueryRequest,
  TimelineEntry,
  WorkspaceFileEntry,
} from '@hexagon/protocol-ts'
import { ChatView } from '@/components/views/ChatView'
import { QuickReplyBar, formatReplyExcerptForDisplay } from '@/components/chat/ChatComposerExtras'
import IdeEditorPane from '@/components/views/IdeEditorPane'
import { TooltipProvider } from '@/components/ui/tooltip'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport/demoTransport'
import { ProtocolErrorException } from '@/transport/client'
import i18n from '@/i18n'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let container: HTMLDivElement | null = null
let root: Root | null = null
let demo: DemoTransport

async function mountNode(node: ReactNode) {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  container?.remove()
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
  await act(async () => {
    root!.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return container
}

function makeUserEntry(
  sessionId: string,
  seq: number,
  text: string,
  opts?: {
    replyTo?: { target_session_id: string; target_seq: number; author_display: string; excerpt: string } | null
    attachments?: Extract<TimelineEntry['kind'], { kind: 'user_message' }>['attachments']
  },
): TimelineEntry {
  return {
    seq,
    session_id: sessionId,
    timestamp_ms: 1765700000000 + seq * 1000,
    kind: {
      kind: 'user_message',
      text,
      attachments: opts?.attachments ?? [],
      mentions: [],
      reply_to: opts?.replyTo ?? null,
    },
  }
}

function makeAssistantEntry(
  sessionId: string,
  seq: number,
  turnId: string,
  text: string,
  toolReceipts: Extract<TimelineEntry['kind'], { kind: 'assistant_message' }>['tool_receipts'] = [],
): TimelineEntry {
  return {
    seq,
    session_id: sessionId,
    timestamp_ms: 1765700000000 + seq * 1000,
    kind: {
      kind: 'assistant_message',
      bot_id: 'bot-architect',
      turn_id: turnId,
      attempt_epoch: 1,
      backend_id: 'agy',
      model_id: 'gemini-4-neon',
      text,
      reasoning_summary: null,
      tool_receipts: toolReceipts,
    },
  }
}

function makeSystemNotice(
  sessionId: string,
  seq: number,
  code: ErrorCode,
  message: string,
): TimelineEntry {
  return {
    seq,
    session_id: sessionId,
    timestamp_ms: 1765700000000 + seq * 1000,
    kind: {
      kind: 'system_notice',
      severity: 'alert',
      code,
      message,
    },
  }
}

beforeEach(async () => {
  await i18n.changeLanguage('en')
  demo = new DemoTransport({ streamDelayMs: 0 })
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
})

afterEach(async () => {
  vi.useRealTimers()
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  container?.remove()
  container = null
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
  vi.restoreAllMocks()
})

// Mirror of crates/hex-daemon/src/transport/wire/w3_work.rs `markdown_plain_text` (`INV-D68-01`).
function backendMarkdownPlainText(input: string): string {
  const parseLink = (rest: string): [string, number] | null => {
    if (!rest.startsWith('[')) return null
    const afterOpen = rest.slice(1)
    let labelEnd = -1
    for (let idx = 0; idx < afterOpen.length; idx += 1) {
      const ch = afterOpen[idx]
      if (ch === '\n' || ch === '[') return null
      if (ch === ']') {
        labelEnd = idx
        break
      }
    }
    if (labelEnd <= 0) return null
    const label = afterOpen.slice(0, labelEnd)
    const afterBracket = afterOpen.slice(labelEnd + 1)
    if (!afterBracket.startsWith('(')) return null
    const afterParen = afterBracket.slice(1)
    let depth = 1
    for (let idx = 0; idx < afterParen.length; idx += 1) {
      const ch = afterParen[idx]
      if (ch === '\n') return null
      if (ch === '(') depth += 1
      else if (ch === ')') {
        depth -= 1
        if (depth === 0) {
          if (idx === 0) return null
          return [label, 1 + labelEnd + 1 + 1 + idx + 1]
        }
      }
    }
    return null
  }

  let collapsed = ''
  for (let i = 0; i < input.length; ) {
    const rest = input.slice(i)
    const parsed = rest.startsWith('[') ? parseLink(rest) : null
    if (parsed) {
      collapsed += parsed[0]
      i += parsed[1]
      continue
    }
    collapsed += rest[0]
    i += 1
  }

  const isAsciiAlnum = (ch: string | undefined) => Boolean(ch && /^[0-9A-Za-z]$/.test(ch))
  let plain = ''
  for (let j = 0; j < collapsed.length; ) {
    if (collapsed.startsWith('**', j)) {
      j += 2
      continue
    }
    if (collapsed.startsWith('__', j)) {
      const prevAlnum = j > 0 && isAsciiAlnum(collapsed[j - 1])
      const nextAlnum = isAsciiAlnum(collapsed[j + 2])
      if (!(prevAlnum && nextAlnum)) {
        j += 2
        continue
      }
    }
    const ch = collapsed[j]
    if (ch !== '`') plain += ch
    j += 1
  }
  return plain
}

function satisfiesInvD6801(sourceText: string, wireExcerpt: string): boolean {
  return sourceText.includes(wireExcerpt) || backendMarkdownPlainText(sourceText).includes(wireExcerpt)
}

describe('D74-1 / D75: Wire INV-D68-01 excerpt integrity + display-only sanitization + long quote overflow fix', () => {
  it('preserves wire INV-D68-01 integrity on multiline bold bulleted assistant replies and verbatim selectedText', async () => {
    const sid = 'sess-demo-repo'
    await act(async () => {
      await useAppStore.getState().selectSession(sid)
    })
    const baseSnap = useAppStore.getState().snapshots[sid]!

    // Exact 05d-quote-error.png multiline bold bulleted assistant reply
    const exact05dReply =
      '我可以帮你处理多种任务，主要包括：\n\n- **编程与开发**：编写、重构、调试代码与解释技术概念。\n- **信息查询与研究**：汇总资料、提炼要点与对比方案。'
    const linkedReply =
      '请查看 [架构文档](https://example.com/arch) 了解：\n\n- 保持 wire 原始换行与列表前缀不变。'

    let currentSnap: CanonicalSessionSnapshot = {
      ...baseSnap,
      head_seq: 2,
      entries: [
        makeAssistantEntry(sid, 1, 'turn-d75-05d', exact05dReply),
        makeAssistantEntry(sid, 2, 'turn-d75-link', linkedReply),
      ],
      summary: { ...baseSnap.summary, is_running: false },
    }
    await act(async () => {
      useAppStore.setState((s) => ({
        snapshots: { ...s.snapshots, [sid]: currentSnap },
      }))
    })

    const sentCommands: CommandRequest[] = []
    const origCommand = demo.command.bind(demo)
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation((req: QueryRequest) => {
      if (req.op === 'load_session' && req.session_id === sid) {
        return Promise.resolve({ op: 'session_loaded', snapshot: currentSnap })
      }
      return origQuery(req)
    })
    vi.spyOn(demo, 'command').mockImplementation((req: CommandRequest) => {
      sentCommands.push(req)
      if (req.op === 'send_message') {
        const nextSeq = currentSnap.head_seq + 1
        currentSnap = {
          ...currentSnap,
          head_seq: nextSeq,
          entries: [
            ...currentSnap.entries,
            makeUserEntry(sid, nextSeq, req.text, { replyTo: req.reply_to ?? null }),
          ],
          summary: { ...currentSnap.summary, last_seq: nextSeq, is_running: false },
        }
        return Promise.resolve({
          op: 'message_accepted',
          session_id: req.session_id,
          user_entry_seq: nextSeq,
          dispatched_turn_ids: [`turn-wire-${nextSeq}`],
        })
      }
      return origCommand(req)
    })

    const el = await mountNode(<ChatView />)

    // 1. Clicking [data-msg-reply] on exact 05d reply and sending follow-up keeps \n\n, "- ", "**" intact on wire
    const replyBtn1 = el.querySelector<HTMLButtonElement>('[data-entry-seq="1"] [data-msg-reply]')!
    expect(replyBtn1).not.toBeNull()
    await act(async () => {
      replyBtn1.click()
    })

    // QuickReplyBar displays sanitized plain text while store retains exact wire excerpt
    const quickBar = el.querySelector<HTMLElement>('[data-slot="quick-reply-bar"]')!
    expect(quickBar).not.toBeNull()
    expect(quickBar.textContent).toContain('我可以帮你处理多种任务，主要包括： 编程与开发：编写、重构、调试代码与解释技术概念。')
    expect(quickBar.textContent).not.toContain('**')
    expect(quickBar.textContent).not.toContain('- ')

    const storeExcerpt1 = useAppStore.getState().replyToBySession[sid]?.excerpt ?? ''
    expect(storeExcerpt1).toBe(exact05dReply.slice(0, 120))
    expect(storeExcerpt1).toContain('\n\n')
    expect(storeExcerpt1).toContain('- ')
    expect(storeExcerpt1).toContain('**')

    await act(async () => {
      await useAppStore.getState().sendMessage(sid, '请详细展开编程与开发部分')
    })
    const send1 = sentCommands.find((c) => c.op === 'send_message')
    expect(send1 && send1.op === 'send_message').toBe(true)
    if (send1 && send1.op === 'send_message') {
      const wireExcerpt = send1.reply_to?.excerpt ?? ''
      expect(wireExcerpt).toBe(exact05dReply.slice(0, 120))
      expect(wireExcerpt).toContain('\n\n')
      expect(wireExcerpt).toContain('- ')
      expect(wireExcerpt).toContain('**')
      expect(satisfiesInvD6801(exact05dReply, wireExcerpt)).toBe(true)
    }

    // Rendered quoted-reply bubble on the sent follow-up message displays clean plain text
    const sentQuoted = el.querySelector<HTMLElement>('[data-entry-seq="3"] [data-slot="quoted-reply"]')!
    expect(sentQuoted).not.toBeNull()
    expect(sentQuoted.children[1]?.textContent).toContain('我可以帮你处理多种任务，主要包括： 编程与开发：编写、重构、调试代码与解释技术概念。')
    expect(sentQuoted.children[1]?.textContent).not.toContain('**')
    expect(sentQuoted.children[1]?.textContent).not.toContain('- ')

    // 2. Fallback reply on linked multiline message folds only the Markdown link while preserving \n\n and "- "
    const replyBtn2 = el.querySelector<HTMLButtonElement>('[data-entry-seq="2"] [data-msg-reply]')!
    expect(replyBtn2).not.toBeNull()
    await act(async () => {
      replyBtn2.click()
    })
    const linkedWireExcerpt = useAppStore.getState().replyToBySession[sid]?.excerpt ?? ''
    expect(linkedWireExcerpt).toBe('请查看 架构文档 了解：\n\n- 保持 wire 原始换行与列表前缀不变。')
    expect(linkedWireExcerpt).not.toContain('https://example.com/arch')
    expect(satisfiesInvD6801(linkedReply, linkedWireExcerpt)).toBe(true)

    // 3. Selected text with multiline/Markdown via MessageContextMenu quickReply is preserved VERBATIM (.trim().slice(0, 120))
    const msgHost = el.querySelector<HTMLElement>('[data-msg-menu-host="asst-1"]')!
    expect(msgHost).not.toBeNull()
    const rawSelected =
      '  主要包括：\n\n- **编程与开发**：编写、重构、调试代码与解释技术概念。\n- **信息查询与研究**：汇总资料、提炼要点与对比方案。' +
      ' [raw](https://example.com/keep) ' +
      'A'.repeat(90) +
      '  '
    const expectedVerbatim = rawSelected.trim().slice(0, 120)
    const getSelectionSpy = vi.spyOn(window, 'getSelection').mockReturnValue({
      isCollapsed: false,
      rangeCount: 1,
      anchorNode: msgHost,
      focusNode: msgHost,
      toString: () => rawSelected,
    } as unknown as Selection)

    await act(async () => {
      msgHost.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 }))
    })
    const quickReplyItem = document.querySelector<HTMLElement>('[data-ctx-item="quickReply"]')!
    expect(quickReplyItem).not.toBeNull()
    await act(async () => {
      quickReplyItem.click()
    })
    getSelectionSpy.mockRestore()

    const selectedWireExcerpt = useAppStore.getState().replyToBySession[sid]?.excerpt ?? ''
    expect(selectedWireExcerpt).toBe(expectedVerbatim)
    expect(selectedWireExcerpt).toContain('\n\n- **编程与开发**')
    expect(selectedWireExcerpt.length).toBe(120)

    await act(async () => {
      await useAppStore.getState().sendMessage(sid, '按选中片段继续')
    })
    const sendCalls = sentCommands.filter((c) => c.op === 'send_message')
    const send2 = sendCalls[sendCalls.length - 1]
    expect(send2 && send2.op === 'send_message').toBe(true)
    if (send2 && send2.op === 'send_message') {
      expect(send2.reply_to?.excerpt).toBe(expectedVerbatim)
    }

    // 4. Rendered selection substring directly inside exact05dReply satisfies INV-D68-01 verbatim on the wire
    const renderedSubSelection = '  - **编程与开发**：编写、重构、调试代码与解释技术概念。\n- **信息查询与研究**  '
    const getSelectionSpy2 = vi.spyOn(window, 'getSelection').mockReturnValue({
      isCollapsed: false,
      rangeCount: 1,
      anchorNode: msgHost,
      focusNode: msgHost,
      toString: () => renderedSubSelection,
    } as unknown as Selection)
    await act(async () => {
      msgHost.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2 }))
    })
    await act(async () => {
      document.querySelector<HTMLElement>('[data-ctx-item="quickReply"]')!.click()
    })
    getSelectionSpy2.mockRestore()

    const wireSub = useAppStore.getState().replyToBySession[sid]?.excerpt ?? ''
    expect(wireSub).toBe(renderedSubSelection.trim())
    expect(satisfiesInvD6801(exact05dReply, wireSub)).toBe(true)
  })

  it('sanitizes Markdown purely at display time in formatReplyExcerptForDisplay, QuickReplyBar, and historical [data-slot="quoted-reply"] while preserving snake_case and pure-punctuation fallback', async () => {
    const markdownExcerpt = [
      '# **Heading**',
      '> __under__ snake_case *italic* ~~strike~~',
      '- [link](https://example.com) ![img](https://example.com/a.png) `inline_code`',
      '1. item_one',
      '```ts',
      'const my_var = 42',
      '```',
    ].join('\n')

    const formatted = formatReplyExcerptForDisplay(markdownExcerpt)
    expect(formatted).toBe(
      'Heading under snake_case italic strike link img inline_code item_one const my_var = 42',
    )
    expect(formatted).not.toMatch(/[*~`#>[\]]|https?:\/\//)
    expect(formatted).toContain('snake_case')
    expect(formatted).toContain('inline_code')
    expect(formatted).toContain('item_one')
    expect(formatted).toContain('my_var')

    // Pure-punctuation / marker-only excerpts fall back to non-empty collapsed text
    expect(formatReplyExcerptForDisplay('***')).toBe('***')
    expect(formatReplyExcerptForDisplay('  >   **__~~**  \n  ')).toBe('> **__~~**')
    expect(formatReplyExcerptForDisplay('```\n```')).toBe('``` ```')

    // 1. QuickReplyBar renders clean sanitized display text without mutating replyTo.excerpt
    const sid = 'sess-demo-repo'
    await act(async () => {
      await useAppStore.getState().selectSession(sid)
    })
    const quickBarHost = await mountNode(
      <QuickReplyBar
        replyTo={{
          target_session_id: sid,
          target_seq: 1,
          author_display: 'Architect',
          excerpt: markdownExcerpt,
        }}
        onClear={() => {}}
      />,
    )
    const quickBarText = quickBarHost.querySelector<HTMLElement>('[data-slot="quick-reply-bar"]')?.textContent ?? ''
    expect(quickBarText).toContain(formatted)
    expect(quickBarText).not.toMatch(/[*~`#>[\]]|https?:\/\//)

    // 2. Historical persisted raw-Markdown excerpt inside ChatMessageItem [data-slot="quoted-reply"]
    //    renders clean plain text while keeping all D74-1 anti-overflow classes intact
    const baseSnap = useAppStore.getState().snapshots[sid]!
    const historicalRawExcerpt =
      '我可以帮你处理多种任务，主要包括：\n\n- **编程与开发**：`snake_case` [文档](https://example.com/doc) ~~旧~~ *斜* __粗__'
    const historicalUserEntry = makeUserEntry(sid, 1, '收到，继续。', {
      replyTo: {
        target_session_id: sid,
        target_seq: 0,
        author_display: 'Architect',
        excerpt: historicalRawExcerpt,
      },
    })
    await act(async () => {
      useAppStore.setState((s) => ({
        snapshots: {
          ...s.snapshots,
          [sid]: {
            ...baseSnap,
            head_seq: 1,
            entries: [historicalUserEntry],
            summary: { ...baseSnap.summary, is_running: false },
          },
        },
      }))
    })

    const el = await mountNode(<ChatView />)
    const quoted = el.querySelector<HTMLElement>('[data-slot="quoted-reply"]')!
    expect(quoted).not.toBeNull()
    expect(quoted.className).toContain('min-w-0')
    expect(quoted.className).toContain('max-w-full')
    expect(quoted.className).toContain('overflow-hidden')
    const authorLine = quoted.children[0] as HTMLElement
    const excerptLine = quoted.children[1] as HTMLElement
    expect(authorLine.className).toContain('truncate')
    expect(excerptLine.className).toContain('line-clamp-2')
    expect(excerptLine.className).toContain('break-words')
    expect(excerptLine.className).toContain('[overflow-wrap:anywhere]')
    expect(excerptLine.textContent).toBe(
      '我可以帮你处理多种任务，主要包括： 编程与开发：snake_case 文档 旧 斜 粗',
    )
    expect(excerptLine.textContent).not.toMatch(/[*~`#>[\]]|https?:\/\//)
  })

  it('applies min-w-0, max-w-full, overflow-hidden, line-clamp-2, break-words, and [overflow-wrap:anywhere] to long-quote user bubbles and inline edit', async () => {
    const sid = 'sess-demo-repo'
    await act(async () => {
      await useAppStore.getState().selectSession(sid)
    })
    const baseSnap = useAppStore.getState().snapshots[sid]!
    const unbroken120 = `https://example.com/${'segment'.repeat(16)}`.slice(0, 120)

    const userWithLongQuote = makeUserEntry(sid, 1, '请用两句话说说你能怎样帮助制作 SVG 动画。', {
      replyTo: {
        target_session_id: sid,
        target_seq: 0,
        author_display: 'Architect',
        excerpt: unbroken120,
      },
      attachments: [
        {
          kind: 'file_ref',
          display_path: 'src/very_long_filename_for_overflow_check.ts',
          mime_type: 'text/typescript',
          byte_len: 1024,
        },
      ],
    })

    await act(async () => {
      useAppStore.setState((s) => ({
        snapshots: {
          ...s.snapshots,
          [sid]: { ...baseSnap, head_seq: 1, entries: [userWithLongQuote], summary: { ...baseSnap.summary, is_running: false } },
        },
      }))
    })

    const el = await mountNode(<ChatView />)
    const row = el.querySelector<HTMLElement>('[data-entry-seq="1"][data-entry-kind="user_message"]')!
    expect(row).not.toBeNull()

    const outerWrapper = row.firstElementChild as HTMLElement
    expect(outerWrapper.className).toContain('min-w-0')
    expect(outerWrapper.className).toContain('max-w-[82%]')

    const bubble = row.querySelector<HTMLElement>('[data-msg-menu-host="user-1"]')!
    expect(bubble.className).toContain('min-w-0')
    expect(bubble.className).toContain('max-w-full')
    expect(bubble.className).toContain('overflow-hidden')

    const quoted = row.querySelector<HTMLElement>('[data-slot="quoted-reply"]')!
    expect(quoted.className).toContain('min-w-0')
    expect(quoted.className).toContain('max-w-full')
    expect(quoted.className).toContain('overflow-hidden')

    const authorLine = quoted.children[0] as HTMLElement
    const excerptLine = quoted.children[1] as HTMLElement
    expect(authorLine.className).toContain('truncate')
    expect(excerptLine.className).toContain('line-clamp-2')
    expect(excerptLine.className).toContain('break-words')
    expect(excerptLine.className).toContain('[overflow-wrap:anywhere]')
    expect(excerptLine.className).not.toContain('truncate')

    const mdUser = row.querySelector<HTMLElement>('.hx-md-user')!
    expect(mdUser.className).toContain('min-w-0')
    expect(mdUser.className).toContain('max-w-full')

    const attWrap = outerWrapper.children[1] as HTMLElement
    expect(attWrap.className).toContain('min-w-0')
    expect(attWrap.className).toContain('max-w-full')

    // Inline edit mode preserves min-w-[min(280px,100%)] max-w-full
    const editBtn = row.querySelector<HTMLButtonElement>('[data-msg-edit-regen]')!
    expect(editBtn).not.toBeNull()
    await act(async () => {
      editBtn.click()
    })
    const editBox = row.querySelector<HTMLElement>('[data-slot="inline-edit-regenerate"]')!
    expect(editBox).not.toBeNull()
    expect(editBox.className).toContain('min-w-[min(280px,100%)]')
    expect(editBox.className).toContain('max-w-full')
  })
})

describe('D74-2: Pre-opened IdeEditorPane event-driven 150ms debounced auto-refresh', () => {
  async function selectBoundSession() {
    const st = useAppStore.getState()
    const bound = st.sessions.find((s) => !s.archived && s.workspace.kind !== 'unbound')!
    const scopeId = bound.workspace.kind !== 'unbound' ? bound.workspace.scope_id : ''
    await act(async () => {
      await useAppStore.getState().selectSession(bound.session_id)
      useAppStore.setState({ toasts: [], workspaceFilesByKey: {}, workspaceFilesErrorByKey: {}, workspaceTreeVersionByScope: {} })
    })
    return { sessionId: bound.session_id, scopeId }
  }

  it('refreshes pre-opened empty IDE on resolveToolApproval(approved_once / approved_session), ignores rejected, and preserves dirty drafts', async () => {
    vi.useFakeTimers()
    const { sessionId, scopeId } = await selectBoundSession()

    let rootFiles: WorkspaceFileEntry[] = []
    const origQuery = demo.query.bind(demo)
    const origCommand = demo.command.bind(demo)
    const querySpy = vi.spyOn(demo, 'query').mockImplementation((req: QueryRequest) => {
      if (req.op === 'list_workspace_files' && req.scope_id === scopeId && (req.rel_dir ?? null) === null) {
        return Promise.resolve({ op: 'workspace_files', scope_id: scopeId, entries: rootFiles })
      }
      return origQuery(req)
    })
    vi.spyOn(demo, 'command').mockImplementation((req) => {
      if (req.op === 'resolve_tool_approval') {
        return Promise.resolve({
          op: 'tool_approval_resolved',
          approval_id: req.approval_id,
          resolution: req.resolution,
          session_id: req.session_id,
          resolved_at_ms: Date.now(),
        })
      }
      return origCommand(req)
    })

    const el = await mountNode(<IdeEditorPane />)
    expect(querySpy.mock.calls.filter(([r]) => r.op === 'list_workspace_files')).toHaveLength(1)
    expect(el.querySelectorAll('[data-ide-tree-item]')).toHaveLength(0)

    // Seed dirty draft to prove refresh never clobbers ideDraftsByPath
    await act(async () => {
      useAppStore.setState({
        ideOpenTabs: ['notes.md'],
        ideActivePath: 'notes.md',
        ideContentByPath: { 'notes.md': 'original' },
        ideDraftsByPath: { 'notes.md': 'unsaved user draft' },
      })
    })

    // 1. rejected -> does NOT bump version or trigger refresh
    await act(async () => {
      await useAppStore.getState().resolveToolApproval({
        sessionId,
        approvalId: 'appr-reject-1',
        resolution: 'rejected',
        requiresHostReceipt: false,
      })
      vi.advanceTimersByTime(250)
    })
    expect(useAppStore.getState().workspaceTreeVersionByScope[scopeId] ?? 0).toBe(0)
    expect(querySpy.mock.calls.filter(([r]) => r.op === 'list_workspace_files')).toHaveLength(1)

    // 2. approved_once -> bumps version and refreshes root after 150ms
    rootFiles = [{ rel_path: 'index.html', name: 'index.html', is_dir: false, size_bytes: 128, git_status: '??' }]
    await act(async () => {
      await useAppStore.getState().resolveToolApproval({
        sessionId,
        approvalId: 'appr-once-1',
        resolution: 'approved_once',
        requiresHostReceipt: false,
      })
    })
    expect(useAppStore.getState().workspaceTreeVersionByScope[scopeId]).toBe(1)
    // Before 150ms debounce elapses, no refresh RPC yet
    expect(querySpy.mock.calls.filter(([r]) => r.op === 'list_workspace_files')).toHaveLength(1)

    await act(async () => {
      vi.advanceTimersByTime(150)
    })
    expect(querySpy.mock.calls.filter(([r]) => r.op === 'list_workspace_files')).toHaveLength(2)
    expect(el.querySelector('[data-ide-tree-item="index.html"]')).not.toBeNull()
    expect(useAppStore.getState().ideDraftsByPath['notes.md']).toBe('unsaved user draft')

    // 3. approved_session also bumps & refreshes (using non-tauri demo transport)
    rootFiles = [
      ...rootFiles,
      { rel_path: 'app.js', name: 'app.js', is_dir: false, size_bytes: 256, git_status: '??' },
    ]
    await act(async () => {
      await useAppStore.getState().resolveToolApproval({
        sessionId,
        approvalId: 'appr-sess-1',
        resolution: 'approved_session',
        requiresHostReceipt: false,
      })
    })
    await act(async () => {
      vi.advanceTimersByTime(150)
    })
    expect(useAppStore.getState().workspaceTreeVersionByScope[scopeId]).toBe(2)
    expect(querySpy.mock.calls.filter(([r]) => r.op === 'list_workspace_files')).toHaveLength(3)
    expect(el.querySelector('[data-ide-tree-item="app.js"]')).not.toBeNull()
    expect(useAppStore.getState().ideDraftsByPath['notes.md']).toBe('unsaved user draft')
  })

  it('refreshes root + expanded subdirs on mid-turn tool_event(committed), coalesces bursts, handles turn lifecycle events, and suppresses silent subdir error toasts', async () => {
    vi.useFakeTimers()
    const { sessionId, scopeId } = await selectBoundSession()

    let srcFiles: WorkspaceFileEntry[] = [{ rel_path: 'src/main.ts', name: 'main.ts', is_dir: false, size_bytes: 64 }]
    let failDeletedSubdir = false
    const origQuery = demo.query.bind(demo)
    const querySpy = vi.spyOn(demo, 'query').mockImplementation((req: QueryRequest) => {
      if (req.op === 'list_workspace_files' && req.scope_id === scopeId) {
        if (req.rel_dir == null) {
          return Promise.resolve({
            op: 'workspace_files',
            scope_id: scopeId,
            entries: [
              { rel_path: 'src', name: 'src', is_dir: true, size_bytes: 0 },
              { rel_path: 'old', name: 'old', is_dir: true, size_bytes: 0 },
            ],
          })
        }
        if (req.rel_dir === 'src') return Promise.resolve({ op: 'workspace_files', scope_id: scopeId, entries: srcFiles })
        if (req.rel_dir === 'old') {
          if (failDeletedSubdir) {
            return Promise.reject(
              new ProtocolErrorException({
                code: 'not_found',
                message: 'Directory removed',
                retryable: false,
                recovery_action: { kind: 'none' },
              }),
            )
          }
          return Promise.resolve({ op: 'workspace_files', scope_id: scopeId, entries: [] })
        }
      }
      return origQuery(req)
    })

    const el = await mountNode(<IdeEditorPane />)
    // Expand both 'src' and 'old' subdirs
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-tree-item="src"]')!.click()
      el.querySelector<HTMLButtonElement>('[data-ide-tree-item="old"]')!.click()
    })
    const baselineCalls = querySpy.mock.calls.filter(([r]) => r.op === 'list_workspace_files').length
    expect(baselineCalls).toBe(3) // root + src + old

    // Start active turn (still running)
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: sessionId,
        turn_id: 'turn-live-d74',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        backend_id: 'agy',
        model_id: 'gemini-4-neon',
        seq: 1,
        timestamp_ms: Date.now(),
      })
    })

    // Mid-turn write_or_command_card committed + rapid burst coalescing + silent deleted subdir error
    srcFiles = [
      ...srcFiles,
      { rel_path: 'src/generated.ts', name: 'generated.ts', is_dir: false, size_bytes: 120, git_status: '??' },
    ]
    failDeletedSubdir = true
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'tool_event',
        session_id: sessionId,
        turn_id: 'turn-live-d74',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        seq: 2,
        receipt: {
          call_id: 'call-write-1',
          tool_name: 'write_file',
          tier: 'write_or_command_card',
          status: 'committed',
          summary: 'Wrote src/generated.ts',
          affected_target: 'src/generated.ts',
        },
      })
      // Duplicate committed status for same call_id should not bump again
      const vAfterFirst = useAppStore.getState().workspaceTreeVersionByScope[scopeId]
      useAppStore.getState().applyStreamDelta({
        kind: 'tool_event',
        session_id: sessionId,
        turn_id: 'turn-live-d74',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        seq: 3,
        receipt: {
          call_id: 'call-write-1',
          tool_name: 'write_file',
          tier: 'write_or_command_card',
          status: 'committed',
          summary: 'Wrote src/generated.ts',
          affected_target: 'src/generated.ts',
        },
      })
      expect(useAppStore.getState().workspaceTreeVersionByScope[scopeId]).toBe(vAfterFirst)
    })
    // Second distinct write within 50ms resets the 150ms debounce timer and coalesces into 1 refresh round
    await act(async () => {
      vi.advanceTimersByTime(50)
      useAppStore.getState().applyStreamDelta({
        kind: 'tool_event',
        session_id: sessionId,
        turn_id: 'turn-live-d74',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        seq: 4,
        receipt: {
          call_id: 'call-write-2',
          tool_name: 'write_file',
          tier: 'write_or_command_card',
          status: 'committed',
          summary: 'Wrote src/extra.ts',
          affected_target: 'src/extra.ts',
        },
      })
    })
    // Still before 150ms since second event -> 0 refresh RPCs yet
    await act(async () => {
      vi.advanceTimersByTime(100)
    })
    expect(querySpy.mock.calls.filter(([r]) => r.op === 'list_workspace_files').length - baselineCalls).toBe(0)
    await act(async () => {
      vi.advanceTimersByTime(50)
    })

    // Turn is STILL running, yet root + src + old refreshed in ONE coalesced round (+3 RPCs)
    expect(useAppStore.getState().liveTurns[sessionId]?.turn_id).toBe('turn-live-d74')
    const afterBurstCalls = querySpy.mock.calls.filter(([r]) => r.op === 'list_workspace_files').length
    expect(afterBurstCalls - baselineCalls).toBe(3)
    expect(el.querySelector('[data-ide-tree-item="src/generated.ts"]')).not.toBeNull()
    // Deleted subdir error recorded silently without error toast spam
    expect(useAppStore.getState().workspaceFilesErrorByKey[`${scopeId}:old`]?.code).toBe('not_found')
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)

    // turn_completed triggers refresh
    failDeletedSubdir = false
    const beforeCompleted = querySpy.mock.calls.filter(([r]) => r.op === 'list_workspace_files').length
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_completed',
        session_id: sessionId,
        turn_id: 'turn-live-d74',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        seq: 5,
        committed_seq: 99,
        active_generation_ms: 100,
        output_tokens: 10,
        live_tok_per_sec: null,
      })
    })
    await act(async () => {
      vi.advanceTimersByTime(150)
    })
    expect(querySpy.mock.calls.filter(([r]) => r.op === 'list_workspace_files').length - beforeCompleted).toBe(3)

    // turn_failed (matching live turn) triggers refresh
    const beforeFailed = querySpy.mock.calls.filter(([r]) => r.op === 'list_workspace_files').length
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: sessionId,
        turn_id: 'turn-fail-d74',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        backend_id: 'agy',
        model_id: 'gemini-4-neon',
        seq: 6,
        timestamp_ms: Date.now(),
      })
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_failed',
        session_id: sessionId,
        turn_id: 'turn-fail-d74',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        seq: 7,
        failure: 'chain_exhausted',
        error: { code: 'backend_unavailable', message: 'Failed', retryable: true, recovery_action: { kind: 'none' } },
        per_slot_reasons: [],
      })
    })
    await act(async () => {
      vi.advanceTimersByTime(150)
    })
    expect(querySpy.mock.calls.filter(([r]) => r.op === 'list_workspace_files').length - beforeFailed).toBe(3)

    // turn_cancelled triggers refresh
    const beforeCancelled = querySpy.mock.calls.filter(([r]) => r.op === 'list_workspace_files').length
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_cancelled',
        session_id: sessionId,
        turn_id: 'turn-cancel-d74',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        seq: 8,
        cleanup: 'confirmed',
      })
    })
    await act(async () => {
      vi.advanceTimersByTime(150)
    })
    expect(querySpy.mock.calls.filter(([r]) => r.op === 'list_workspace_files').length - beforeCancelled).toBe(3)
  })

  it('triggers 0 extra list_workspace_files RPCs when IdeEditorPane is unmounted and skips refresh when unauthorized', async () => {
    vi.useFakeTimers()
    const { sessionId, scopeId } = await selectBoundSession()
    const origQuery = demo.query.bind(demo)
    let unauthorized = false
    const querySpy = vi.spyOn(demo, 'query').mockImplementation((req: QueryRequest) => {
      if (req.op === 'list_workspace_files' && unauthorized) {
        return Promise.reject(
          new ProtocolErrorException({
            code: 'unauthorized',
            message: 'Unauthorized',
            retryable: false,
            recovery_action: { kind: 'none' },
          }),
        )
      }
      return origQuery(req)
    })

    // 1. Unmounted IDE -> 0 RPCs on version bumps & turn events
    await act(async () => {
      useAppStore.getState().bumpWorkspaceTreeVersion(scopeId)
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_cancelled',
        session_id: sessionId,
        turn_id: 'turn-unmounted',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        seq: 1,
        cleanup: 'confirmed',
      })
      vi.advanceTimersByTime(300)
    })
    expect(querySpy.mock.calls.filter(([r]) => r.op === 'list_workspace_files')).toHaveLength(0)

    // 2. Unauthorized IDE skips background auto-refresh with 0 extra RPCs and 0 error toast spam
    unauthorized = true
    await mountNode(<IdeEditorPane />)
    const callsAfterMount = querySpy.mock.calls.filter(([r]) => r.op === 'list_workspace_files').length
    expect(callsAfterMount).toBe(1)

    await act(async () => {
      useAppStore.getState().bumpWorkspaceTreeVersion(scopeId)
      useAppStore.getState().bumpWorkspaceTreeVersion(scopeId)
      vi.advanceTimersByTime(300)
    })
    expect(querySpy.mock.calls.filter(([r]) => r.op === 'list_workspace_files')).toHaveLength(callsAfterMount)
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)
  })
})

describe('D74-4: Single red card deduplication + reloaded historical SystemNotice inspectability', () => {
  it('dedupes no-card legacy timeline to 1 red card and Inspect scrolls to session-inline-error with 0 no-card toast', async () => {
    const sid = 'sess-demo-repo'
    await act(async () => {
      await useAppStore.getState().selectSession(sid)
    })
    const baseSnap = useAppStore.getState().snapshots[sid]!

    await act(async () => {
      useAppStore.setState({
        toasts: [],
        recoveryQueue: null,
        snapshots: {
          ...useAppStore.getState().snapshots,
          [sid]: {
            ...baseSnap,
            head_seq: 2,
            entries: [
              makeUserEntry(sid, 1, 'Create index.html'),
              makeSystemNotice(
                sid,
                2,
                'unknown_side_effect_in_flight',
                'Previous turn paused due to an unconfirmed write side effect.',
              ),
            ],
            summary: { ...baseSnap.summary, is_running: false },
          },
        },
        sessionErrors: {
          ...useAppStore.getState().sessionErrors,
          [sid]: {
            session_id: sid,
            turn_id: 'turn-legacy-nocard',
            error: {
              code: 'unknown_side_effect_in_flight',
              message: 'Write side effect could not be confirmed.',
              retryable: false,
              recovery_action: {
                kind: 'inspect_unknown_side_effect',
                session_id: sid,
                turn_id: 'turn-legacy-nocard',
              },
            },
          },
        },
      })
    })

    const el = await mountNode(<ChatView />)
    const cards = el.querySelectorAll('[data-structured-error-card="true"]')
    expect(cards).toHaveLength(1)
    expect(el.querySelector('[data-entry-seq="2"]')).toBeNull()

    const inlineErr = el.querySelector<HTMLElement>('[data-slot="session-inline-error"]')!
    expect(inlineErr).not.toBeNull()
    const scrollSpy = vi.fn()
    inlineErr.scrollIntoView = scrollSpy

    const inspectBtn = inlineErr.querySelector<HTMLButtonElement>('[data-inspect-unknown-btn]')!
    expect(inspectBtn).not.toBeNull()
    await act(async () => {
      inspectBtn.click()
    })

    expect(scrollSpy).toHaveBeenCalledWith({ behavior: 'smooth', block: 'center' })
    expect(useAppStore.getState().toasts).toHaveLength(0)
  })

  it('dedupes D74-backend outcome_unknown tool-card timeline to 1 red card with working Inspect', async () => {
    const sid = 'sess-demo-repo'
    await act(async () => {
      await useAppStore.getState().selectSession(sid)
    })
    const baseSnap = useAppStore.getState().snapshots[sid]!
    const turnId = 'turn-d74-backend-unknown'
    const callId = 'native-unknown-turn-d74-backend-unknown'

    await act(async () => {
      useAppStore.setState({
        toasts: [],
        recoveryQueue: null,
        snapshots: {
          ...useAppStore.getState().snapshots,
          [sid]: {
            ...baseSnap,
            head_seq: 3,
            entries: [
              makeUserEntry(sid, 1, 'Write index.html'),
              makeAssistantEntry(sid, 2, turnId, '', [
                {
                  call_id: callId,
                  tool_name: 'native_write',
                  tier: 'write_or_command_card',
                  status: 'outcome_unknown',
                  summary: 'Unverified native turn completion — read-only reconciliation required',
                  affected_target: 'index.html',
                },
              ]),
              makeSystemNotice(
                sid,
                3,
                'unknown_side_effect_in_flight',
                'Turn paused due to unverified native turn completion.',
              ),
            ],
            summary: { ...baseSnap.summary, is_running: false },
          },
        },
        sessionErrors: {
          ...useAppStore.getState().sessionErrors,
          [sid]: {
            session_id: sid,
            turn_id: turnId,
            error: {
              code: 'unknown_side_effect_in_flight',
              message: 'Write side effect could not be confirmed.',
              retryable: false,
              recovery_action: {
                kind: 'inspect_unknown_side_effect',
                session_id: sid,
                turn_id: turnId,
              },
            },
          },
        },
      })
    })

    const el = await mountNode(<ChatView />)
    expect(el.querySelectorAll('[data-structured-error-card="true"]')).toHaveLength(1)
    expect(el.querySelector('[data-entry-seq="3"]')).toBeNull()
    const inlineErr = el.querySelector<HTMLElement>('[data-slot="session-inline-error"]')!
    expect(inlineErr).not.toBeNull()

    const unknownCard = el.querySelector<HTMLElement>(`[data-tool-call-id="${callId}"]`)!
    expect(unknownCard).not.toBeNull()
    const scrollSpy = vi.fn()
    unknownCard.scrollIntoView = scrollSpy

    await act(async () => {
      inlineErr.querySelector<HTMLButtonElement>('[data-inspect-unknown-btn]')!.click()
    })
    expect(scrollSpy).toHaveBeenCalled()
    expect(unknownCard.getAttribute('data-tool-expanded')).toBe('true')
  })

  it('reloaded historical timeline (no sessionErrors) keeps single SystemNotice card with Inspect button jumping to and expanding outcome_unknown tool card', async () => {
    const sid = 'sess-demo-repo'
    await act(async () => {
      await useAppStore.getState().selectSession(sid)
    })
    const baseSnap = useAppStore.getState().snapshots[sid]!
    const turnId = 'turn-reloaded-hist'
    const callId = 'native-unknown-reloaded'

    await act(async () => {
      useAppStore.setState({
        toasts: [],
        sessionErrors: {},
        recoveryQueue: null,
        snapshots: {
          ...useAppStore.getState().snapshots,
          [sid]: {
            ...baseSnap,
            head_seq: 3,
            entries: [
              makeUserEntry(sid, 1, 'Modify workspace'),
              makeAssistantEntry(sid, 2, turnId, '', [
                {
                  call_id: callId,
                  tool_name: 'native_write',
                  tier: 'write_or_command_card',
                  status: 'outcome_unknown',
                  summary: 'Unverified native turn completion',
                  affected_target: 'index.html',
                },
              ]),
              makeSystemNotice(
                sid,
                3,
                'unknown_side_effect_in_flight',
                'Previous turn paused due to an unconfirmed write side effect.',
              ),
            ],
            summary: { ...baseSnap.summary, is_running: false },
          },
        },
      })
    })

    const el = await mountNode(<ChatView />)
    expect(el.querySelector('[data-slot="session-inline-error"]')).toBeNull()
    expect(el.querySelectorAll('[data-structured-error-card="true"]')).toHaveLength(1)

    const noticeCard = el.querySelector<HTMLElement>('[data-entry-seq="3"]')!
    expect(noticeCard).not.toBeNull()
    const inspectBtn = noticeCard.querySelector<HTMLButtonElement>('[data-inspect-unknown-btn]')!
    expect(inspectBtn).not.toBeNull()

    const unknownCard = el.querySelector<HTMLElement>(`[data-tool-call-id="${callId}"]`)!
    expect(unknownCard).not.toBeNull()
    expect(unknownCard.getAttribute('data-tool-expanded')).toBe('false')
    const scrollSpy = vi.fn()
    unknownCard.scrollIntoView = scrollSpy

    await act(async () => {
      inspectBtn.click()
    })

    expect(scrollSpy).toHaveBeenCalled()
    expect(unknownCard.getAttribute('data-tool-expanded')).toBe('true')
    expect(unknownCard.getAttribute('data-tool-highlighted')).toBe('true')
    expect(useAppStore.getState().toasts).toHaveLength(0)

    // Unmounting and remounting ChatView with stale store seq must NOT spuriously re-fire Inspect
    expect(useAppStore.getState().unknownSideEffectInspectReq?.seq).toBeGreaterThan(0)
    const protoScrollSpy = vi.spyOn(HTMLElement.prototype, 'scrollIntoView').mockImplementation(() => {})
    const remounted = await mountNode(<ChatView />)
    const remountedCard = remounted.querySelector<HTMLElement>(`[data-tool-call-id="${callId}"]`)!
    expect(remountedCard).not.toBeNull()
    expect(remountedCard.getAttribute('data-tool-expanded')).toBe('false')
    expect(remountedCard.getAttribute('data-tool-highlighted')).not.toBe('true')
    expect(protoScrollSpy).not.toHaveBeenCalled()
    expect(useAppStore.getState().toasts).toHaveLength(0)
  })
})
