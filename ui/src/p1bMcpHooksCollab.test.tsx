// Wave P1-B Comprehensive Regression Suite (External MCP + OAuth 2.1 + User Hooks
// + In-turn AskWizard + Child QuestionBubble + GroupTask Waiting/CloseGuard + cli_interop_delta).
// 0 .skip/.only/.todo, 0 act(...) warnings.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  AskWizardView,
  GroupTaskCloseBlockReason,
  QueryResponse,
  QuestionBubbleView,
  TimelineEntry,
} from '@hexagon/protocol-ts'
import i18n from './i18n'
import { useAppStore } from './store'
import { generateUuidV7 } from './stores/sessionEpochSlice'
import { parseGroupTaskCloseBlockReasons } from './stores/groupTasksSlice'
import { DemoTransport } from './transport/demoTransport'
import { TauriTransport, type TauriBridge } from './transport/tauriTransport'
import {
  assertCommandChannelAllowed,
  hasForgedHostReceipt,
  normalizeCommandForWire,
  shouldRouteUpdateGroupTaskNative,
  shouldRouteUpsertExternalMcpNative,
  shouldRouteUpsertUserHookNative,
} from './transport/nativeCommandRouting'
import { TooltipProvider } from './components/ui/tooltip'
import { ExternalMcpSection } from './components/settings/ExternalMcpSection'
import { UserHooksSection } from './components/settings/UserHooksSection'
import { AskQuestionWizardCard, QuestionBubbleCard } from './components/chat/AskQuestionWizardCard'
import { ChatMessageItem } from './components/chat/ChatMessageItem'
import { NeedsYouView } from './components/views/NeedsYouView'
import { BotsGroupsView } from './components/views/BotsGroupsView'
import { GroupTaskCloseGuardDialog } from './components/views/GroupTaskCloseGuardDialog'
import enLocale from './i18n/locales/en.json'
import esLocale from './i18n/locales/es.json'
import frLocale from './i18n/locales/fr.json'
import ptLocale from './i18n/locales/pt.json'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let activeRoot: Root | null = null
let activeContainer: HTMLDivElement | null = null
let activeTransport: DemoTransport | null = null

async function mountNode(node: ReactNode): Promise<HTMLDivElement> {
  await unmountNode()
  const container = document.createElement('div')
  document.body.appendChild(container)
  activeContainer = container
  const root = createRoot(container)
  activeRoot = root
  await act(async () => {
    root.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return container
}

async function unmountNode(): Promise<void> {
  if (activeRoot) {
    const r = activeRoot
    activeRoot = null
    await act(async () => {
      r.unmount()
    })
  }
  if (activeContainer) {
    activeContainer.remove()
    activeContainer = null
  }
}

function setNativeInputValue(el: HTMLInputElement | HTMLTextAreaElement, value: string): void {
  const proto =
    el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype
  const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set
  setter?.call(el, value)
  el.dispatchEvent(new Event('input', { bubbles: true }))
  el.dispatchEvent(new Event('change', { bubbles: true }))
}

async function flush(ms = 20): Promise<void> {
  await act(async () => {
    await new Promise((r) => setTimeout(r, ms))
  })
}

async function setupDemoStore(): Promise<DemoTransport> {
  const demo = new DemoTransport({ streamDelayMs: 0 })
  activeTransport = demo
  await act(async () => {
    useAppStore.setState({ client: demo })
    await useAppStore.getState().bootstrap()
  })
  return demo
}

beforeEach(async () => {
  await i18n.changeLanguage('en')
})

afterEach(async () => {
  await unmountNode()
  if (activeTransport) {
    await activeTransport.dispose()
    activeTransport = null
  }
  vi.restoreAllMocks()
})

describe('P1-B Stage 1 Exhaustive Closures: cli_interop_delta & ask wizard stream events', () => {
  it('renders cli_interop_delta summary card with goal, edits, pending, auth badge, and Claude epoch caveat', async () => {
    await setupDemoStore()
    const entry: TimelineEntry = {
      seq: 99,
      session_id: generateUuidV7(),
      timestamp_ms: Date.now(),
      kind: {
        kind: 'cli_interop_delta',
        lease_id: generateUuidV7(),
        backend_id: 'claude-code',
        handoff_mode: 'exclusive_lease_handoff',
        summary: {
          lease_id: generateUuidV7(),
          auth_or_config_only: false,
          new_turns_detected: 2,
          goal: 'Verified OAuth PKCE flow in terminal session',
          edits: ['crates/hex-agent/src/live/mcp_oauth.rs', 'ui/src/store.ts'],
          pending: ['Run final integration suite'],
          auth_changed: true,
          claude_context_epoch_recommended: true,
          reconciled_at_ms: Date.now(),
        },
      },
    }

    const container = await mountNode(
      <ChatMessageItem
        entry={entry}
        sessionId={entry.session_id}
        isGroupChat={false}
        isGroupedContinuation={false}
        spacingClass=""
        spacingKind="first"
        retryPrompt={null}
        liveTurnActive={false}
        switched={false}
        bots={useAppStore.getState().bots}
        resolveBotAvatar={() => undefined}
        backendDisplayName={(id) => (id === 'claude-code' ? 'Claude Code CLI' : id)}
        forcedExpandedCalls={{}}
        highlightedCallId={null}
        resolvingToolApprovalId={null}
        onReply={() => {}}
      />,
    )

    const card = container.querySelector('[data-entry-kind="cli_interop_delta"]')
    expect(card).not.toBeNull()
    expect(card?.querySelector('[data-cli-interop-goal]')?.textContent).toContain(
      'Verified OAuth PKCE flow',
    )
    expect(card?.querySelector('[data-cli-interop-edits]')?.textContent).toContain(
      'crates/hex-agent/src/live/mcp_oauth.rs',
    )
    expect(card?.querySelector('[data-cli-interop-pending]')?.textContent).toContain(
      'Run final integration suite',
    )
    expect(card?.querySelector('[data-cli-interop-auth-changed]')).not.toBeNull()
    expect(card?.querySelector('[data-cli-interop-epoch-caveat]')).not.toBeNull()
  })

  it('routes question_wizard_opened and question_wizard_updated stream events into askCollabSlice cleanly', async () => {
    await setupDemoStore()
    const sessionId = useAppStore.getState().activeSessionId ?? generateUuidV7()
    const wizardId = generateUuidV7()
    const wizard: AskWizardView = {
      wizard_id: wizardId,
      session_id: sessionId,
      turn_id: 'turn-p1b-1',
      state: 'pending',
      questions: [
        {
          question_id: 'q1',
          header: 'Deployment target',
          prompt: 'Which target environment should we deploy to?',
          options: [
            { option_id: 'staging', label: 'Staging', recommended: true },
            { option_id: 'prod', label: 'Production' },
          ],
          allow_custom_text: true,
        },
      ],
      draft_answers: [],
      created_at_ms: Date.now(),
      expires_at_ms: Date.now() + 300_000,
      updated_at_ms: Date.now(),
    }

    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'question_wizard_opened',
        session_id: sessionId,
        turn_id: wizard.turn_id,
        wizard,
        seq: 10,
      })
    })
    expect(useAppStore.getState().askWizardsById[wizardId]?.state).toBe('pending')

    await act(async () => {
      useAppStore.getState().updateAskWizardDraft(wizardId, {
        question_id: 'q1',
        selected_option_ids: ['staging'],
        custom_text: 'Keep canary traffic at 10%',
      })
      useAppStore.getState().applyStreamDelta({
        kind: 'question_wizard_updated',
        session_id: sessionId,
        wizard_id: wizardId,
        state: 'expired_to_needs_you',
        needs_you_item_id: 'ny-wizard-1',
        seq: 11,
      })
    })

    const updated = useAppStore.getState().askWizardsById[wizardId]
    expect(updated?.state).toBe('expired_to_needs_you')
    expect(updated?.needs_you_item_id).toBe('ny-wizard-1')
    expect(
      useAppStore.getState().askWizardDraftsByKey[`${wizardId}::q1`]?.custom_text,
    ).toBe('Keep canary traffic at 10%')
  })
})

describe('P1-3 External MCP & OAuth 2.1 UI', () => {
  it('enforces Stdio SecretRef-only (no OAuth bar), Remote HTTP OAuth Sign-In/Step-Up/Revoke/Cancel, and .mcp.json approval/reject/tamper', async () => {
    const demo = await setupDemoStore()
    const oauthSpy = vi.spyOn(demo, 'startMcpOAuth')

    const container = await mountNode(<ExternalMcpSection />)
    await flush()

    // Stdio server shows SecretRef badge and NEVER renders OAuth 2.1 controls
    const stdioCard = container.querySelector('[data-ext-mcp-card="ext-mcp-local-git"]')
    expect(stdioCard).not.toBeNull()
    expect(stdioCard?.querySelector('[data-ext-mcp-secret-ref="ext-mcp-local-git"]')).not.toBeNull()
    expect(stdioCard?.querySelector('[data-ext-mcp-oauth-bar="ext-mcp-local-git"]')).toBeNull()

    // Remote HTTP server renders OAuth 2.1 controls & zero plaintext tokens in DOM or store
    const remoteCard = container.querySelector('[data-ext-mcp-card="ext-mcp-linear"]')
    expect(remoteCard).not.toBeNull()
    expect(remoteCard?.querySelector('[data-ext-mcp-oauth-bar="ext-mcp-linear"]')).not.toBeNull()
    expect(container.textContent).not.toMatch(/sk-|ghp_|Bearer\s+[A-Za-z0-9._-]{12,}/i)
    expect(JSON.stringify(useAppStore.getState().externalMcpServers)).not.toMatch(
      /access_token|refresh_token|client_secret/i,
    )

    // Revoke OAuth -> status becomes revoked
    const revokeBtn = container.querySelector<HTMLButtonElement>(
      '[data-ext-mcp-oauth-revoke="ext-mcp-linear"]',
    )
    expect(revokeBtn).not.toBeNull()
    await act(async () => {
      revokeBtn!.click()
    })
    await flush()
    expect(
      container.querySelector('[data-ext-mcp-card="ext-mcp-linear"] [data-ext-mcp-oauth-status]')
        ?.getAttribute('data-ext-mcp-oauth-status'),
    ).toBe('revoked')

    // Simulate user_cancelled on OAuth sign-in -> non-error info notice
    demo.p1b.setNextOAuthError({
      code: 'user_cancelled',
      message: 'User cancelled OAuth login',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    const signInBtn = container.querySelector<HTMLButtonElement>(
      '[data-ext-mcp-oauth-login="ext-mcp-linear"]',
    )
    await act(async () => {
      signInBtn!.click()
    })
    await flush()
    expect(oauthSpy).toHaveBeenCalledWith({ serverId: 'ext-mcp-linear', extraScopes: [] })
    const cancelNotice = container.querySelector('[data-ext-mcp-oauth-notice="ext-mcp-linear"]')
    expect(cancelNotice?.getAttribute('data-notice-tone')).toBe('info')

    // Simulate Step-Up required -> clicking Step-Up passes extraScopes & merges scope union
    await act(async () => {
      useAppStore.setState((s) => ({
        externalMcpServers: s.externalMcpServers.map((srv) =>
          srv.server_id === 'ext-mcp-linear'
            ? {
                ...srv,
                oauth_status: {
                  kind: 'step_up_required',
                  required_scopes: ['issues:write'],
                  revocation_epoch: srv.revocation_epoch ?? 1,
                },
              }
            : srv,
        ),
      }))
    })
    const stepUpBtn = container.querySelector<HTMLButtonElement>(
      '[data-ext-mcp-oauth-stepup="ext-mcp-linear"]',
    )
    expect(stepUpBtn).not.toBeNull()
    await act(async () => {
      stepUpBtn!.click()
    })
    await flush()
    expect(oauthSpy).toHaveBeenLastCalledWith({
      serverId: 'ext-mcp-linear',
      extraScopes: ['issues:write'],
    })
    expect(
      container.querySelector('[data-ext-mcp-card="ext-mcp-linear"] [data-ext-mcp-granted-scopes]')
        ?.textContent,
    ).toContain('issues:write')

    // Workspace .mcp.json approvals: tampered warning + approve (via nativeCommand) + reject
    expect(container.querySelector('[data-mcp-approval-tampered="tools/.mcp.json"]')).not.toBeNull()

    const nativeCmdSpy = vi.spyOn(demo, 'nativeCommand')
    const directCmdSpy = vi.spyOn(demo, 'command')
    const approveBtn = container.querySelector<HTMLButtonElement>(
      '[data-mcp-approval-approve=".mcp.json"]',
    )
    await act(async () => {
      approveBtn!.click()
    })
    await flush()
    expect(nativeCmdSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        op: 'approve_workspace_mcp_config',
        rel_path: '.mcp.json',
        host_approval_receipt_id: null,
      }),
    )
    expect(directCmdSpy).not.toHaveBeenCalledWith(
      expect.objectContaining({ op: 'approve_workspace_mcp_config' }),
    )
    expect(
      container
        .querySelector('[data-mcp-approval-row=".mcp.json"]')
        ?.getAttribute('data-mcp-approval-status'),
    ).toBe('approved')

    // Fail-closed routing assertions: approve_workspace_mcp_config forbidden on hex_command & forged receipts blocked
    const sampleApproveReq = {
      op: 'approve_workspace_mcp_config' as const,
      workspace_scope_id: 'ws-demo-repo',
      rel_path: '.mcp.json',
      expected_sha256: 'a1'.repeat(32),
      host_approval_receipt_id: null,
    }
    expect(() => assertCommandChannelAllowed('hex_command', sampleApproveReq)).toThrow()
    expect(() => assertCommandChannelAllowed('hex_native_command', sampleApproveReq)).not.toThrow()
    const forgedApproveReq = {
      ...sampleApproveReq,
      host_approval_receipt_id: generateUuidV7(),
    }
    expect(hasForgedHostReceipt(forgedApproveReq)).toBe(true)
    expect(() => assertCommandChannelAllowed('hex_native_command', forgedApproveReq)).toThrow()
    expect(normalizeCommandForWire(forgedApproveReq)).toMatchObject({
      op: 'approve_workspace_mcp_config',
      host_approval_receipt_id: null,
    })
    await expect(demo.command(sampleApproveReq)).rejects.toThrow()
    await expect(demo.nativeCommand(forgedApproveReq)).rejects.toThrow()

    const rejectBtn = container.querySelector<HTMLButtonElement>(
      '[data-mcp-approval-reject="tools/.mcp.json"]',
    )
    await act(async () => {
      rejectBtn!.click()
    })
    expect(
      container
        .querySelector('[data-mcp-approval-row="tools/.mcp.json"]')
        ?.getAttribute('data-mcp-approval-status'),
    ).toBe('rejected')

    // HTTPS validation rejects plain http:// URL on Add form
    const addBtn = container.querySelector<HTMLButtonElement>('[data-ext-mcp-add-btn]')
    await act(async () => {
      addBtn!.click()
    })
    const nameInput = container.querySelector<HTMLInputElement>('[data-ext-mcp-name-input]')!
    const endpointInput = container.querySelector<HTMLInputElement>('[data-ext-mcp-endpoint-input]')!
    await act(async () => {
      setNativeInputValue(nameInput, 'Insecure Server')
      setNativeInputValue(endpointInput, 'http://mcp.insecure.example/v1')
    })
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-ext-mcp-save-btn]')!.click()
    })
    expect(container.querySelector('[data-ext-mcp-form-error]')).not.toBeNull()
  })
})

describe('P1-4 User Custom Hooks UI', () => {
  it('enforces PreToolUse FailClosed & run_async=false, PostToolUse async, timeout 100..30000 validation, and .hexagon/hooks.json approval', async () => {
    await setupDemoStore()
    const container = await mountNode(<UserHooksSection />)
    await flush()

    // Security boundary note present
    expect(container.querySelector('[data-user-hooks-security-note]')).not.toBeNull()

    // Open Add Hook form -> defaults to PreToolUse, FailClosed, run_async disabled & false
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-user-hook-add-btn]')!.click()
    })
    const asyncSwitch = container.querySelector<HTMLButtonElement>('[data-hook-run-async-switch]')!
    expect(asyncSwitch.getAttribute('aria-disabled')).toBe('true')
    expect(asyncSwitch.getAttribute('data-state')).toBe('unchecked')

    // Timeout validation rejects out-of-range values (< 100 and > 30000)
    const cmdInput = container.querySelector<HTMLInputElement>('[data-hook-command-input]')!
    const timeoutInput = container.querySelector<HTMLInputElement>('[data-hook-timeout-input]')!
    await act(async () => {
      setNativeInputValue(cmdInput, '/usr/local/bin/check-tool')
      setNativeInputValue(timeoutInput, '50')
    })
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-user-hook-save-btn]')!.click()
    })
    expect(container.querySelector('[data-user-hook-form-error]')?.textContent).toContain('100')

    await act(async () => {
      setNativeInputValue(timeoutInput, '45000')
    })
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-user-hook-save-btn]')!.click()
    })
    expect(container.querySelector('[data-user-hook-form-error]')?.textContent).toContain('30000')

    // Valid PreToolUse hook saves with run_async=false even if caller tries to force it
    await act(async () => {
      setNativeInputValue(timeoutInput, '2500')
    })
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-user-hook-save-btn]')!.click()
    })
    await flush()
    expect(container.querySelector('[data-slot="user-hook-form"]')).toBeNull()

    // Direct store upsert of PreToolUse with run_async:true is forced to false
    const forced = await act(async () =>
      useAppStore.getState().upsertUserHook({
        hook_id: 'hook-pre-sync-invariant',
        scope: { kind: 'user_global' },
        event: 'pre_tool_use',
        tool_matcher_glob: 'bash*',
        command: '/usr/local/bin/guard',
        args: [],
        timeout_ms: 5000,
        on_failure: 'fail_closed',
        run_async: true,
        enabled: true,
      }),
    )
    expect(forced?.run_async).toBe(false)

    // PostToolUse supports run_async: true
    const postSaved = await act(async () =>
      useAppStore.getState().upsertUserHook({
        hook_id: 'hook-post-async-ok',
        scope: { kind: 'user_global' },
        event: 'post_tool_use',
        tool_matcher_glob: 'write_file',
        command: '/usr/local/bin/notify',
        args: [],
        timeout_ms: 3000,
        on_failure: 'fail_open',
        run_async: true,
        enabled: true,
      }),
    )
    expect(postSaved?.run_async).toBe(true)

    // Workspace .hexagon/hooks.json approval
    const approveBtn = container.querySelector<HTMLButtonElement>(
      '[data-hook-approval-approve=".hexagon/hooks.json"]',
    )
    expect(approveBtn).not.toBeNull()
    await act(async () => {
      approveBtn!.click()
    })
    await flush()
    expect(
      container
        .querySelector('[data-hook-approval-row=".hexagon/hooks.json"]')
        ?.getAttribute('data-hook-approval-status'),
    ).toBe('approved')
  })
})

describe('P1-5 AskQuestionWizardCard & QuestionBubble', () => {
  it('supports 1-4 question stepper, single/multi-select, recommended badge, lossless draft across steps, submit, cancel, and expired_to_needs_you', async () => {
    const demo = await setupDemoStore()
    const sessionId = generateUuidV7()
    const wizardId = generateUuidV7()
    const wizard: AskWizardView = {
      wizard_id: wizardId,
      session_id: sessionId,
      turn_id: 'turn-wiz-1',
      state: 'pending',
      questions: [
        {
          question_id: 'q-arch',
          header: 'Architecture',
          prompt: 'Choose the caching layer.',
          options: [
            { option_id: 'sqlite', label: 'SQLite WAL', description: 'Zero extra daemon', recommended: true },
            { option_id: 'mem', label: 'In-memory LRU', description: 'Ephemeral cache' },
          ],
          multi_select: false,
          allow_custom_text: true,
          context_refs: [{ rel_path: 'crates/hex-daemon/src/store/main.sql', line_start: 1 }],
        },
        {
          question_id: 'q-checks',
          header: 'Verification',
          prompt: 'Select checks to run.',
          options: [
            { option_id: 'unit', label: 'Unit tests', recommended: true },
            { option_id: 'lint', label: 'Linting' },
          ],
          multi_select: true,
          allow_custom_text: true,
        },
      ],
      draft_answers: [],
      created_at_ms: Date.now(),
      expires_at_ms: Date.now() + 300_000,
      updated_at_ms: Date.now(),
    }

    await act(async () => {
      demo.p1b.openWizard(wizard)
      useAppStore.getState().applyAskCollabStreamDelta({
        kind: 'question_wizard_opened',
        session_id: sessionId,
        turn_id: wizard.turn_id,
        wizard,
        seq: 1,
      })
    })

    const onOpenNeedsYou = vi.fn()
    const container = await mountNode(
      <AskQuestionWizardCard wizard={wizard} onOpenNeedsYou={onOpenNeedsYou} />,
    )

    // Recommended badge visible & single-select option + custom text entered on step 1
    expect(container.querySelector('[data-wizard-recommended="sqlite"]')).not.toBeNull()
    expect(container.querySelector('[data-wizard-context-refs]')?.textContent).toContain('main.sql:1')
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-wizard-option="sqlite"]')!.click()
    })
    const q1Input = container.querySelector<HTMLTextAreaElement>(
      '[data-wizard-custom-input="q-arch"]',
    )!
    await act(async () => {
      setNativeInputValue(q1Input, 'Keep WAL checkpoint under 16MB')
    })

    // Switch to step 2 (multi-select) -> select both options
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-wizard-next-btn]')!.click()
    })
    await flush()
    expect(container.querySelector('[data-wizard-step-counter]')?.textContent).toContain('2 / 2')
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-wizard-option="unit"]')!.click()
      container.querySelector<HTMLButtonElement>('[data-wizard-option="lint"]')!.click()
    })

    // Switch back to step 1 -> lossless draft (selection + custom text) preserved!
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-wizard-prev-btn]')!.click()
    })
    await flush()
    expect(
      container.querySelector<HTMLTextAreaElement>('[data-wizard-custom-input="q-arch"]')?.value,
    ).toBe('Keep WAL checkpoint under 16MB')
    expect(
      container.querySelector('[data-wizard-option="sqlite"]')?.getAttribute('aria-pressed'),
    ).toBe('true')

    // Expire wizard to Needs You -> preserves draft & renders Open Needs You handoff button
    await act(async () => {
      demo.p1b.expireWizardToNeedsYou(wizardId, 'ny-exp-1')
      useAppStore.getState().applyAskCollabStreamDelta({
        kind: 'question_wizard_updated',
        session_id: sessionId,
        wizard_id: wizardId,
        state: 'expired_to_needs_you',
        needs_you_item_id: 'ny-exp-1',
        seq: 2,
      })
    })
    const expiredView = useAppStore.getState().askWizardsById[wizardId]!
    await act(async () => {
      activeRoot!.render(
        <TooltipProvider delayDuration={0}>
          <AskQuestionWizardCard wizard={expiredView} onOpenNeedsYou={onOpenNeedsYou} />
        </TooltipProvider>,
      )
    })
    expect(container.querySelector('[data-wizard-expired-banner]')).not.toBeNull()
    expect(
      container.querySelector<HTMLTextAreaElement>('[data-wizard-custom-input="q-arch"]')?.value,
    ).toBe('Keep WAL checkpoint under 16MB')
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-wizard-open-needs-you]')!.click()
    })
    expect(onOpenNeedsYou).toHaveBeenCalledWith('ny-exp-1')

    // Fresh wizard submit + cancel flows
    const submitWizId = generateUuidV7()
    const submitWiz: AskWizardView = { ...wizard, wizard_id: submitWizId, questions: [wizard.questions[0]] }
    await act(async () => {
      demo.p1b.openWizard(submitWiz)
      useAppStore.getState().applyAskCollabStreamDelta({
        kind: 'question_wizard_opened',
        session_id: sessionId,
        turn_id: 'turn-submit',
        wizard: submitWiz,
        seq: 3,
      })
      useAppStore.getState().updateAskWizardDraft(submitWizId, {
        question_id: 'q-arch',
        selected_option_ids: ['sqlite'],
        custom_text: null,
      })
    })
    const submitted = await act(async () => useAppStore.getState().submitAskWizard(submitWizId))
    expect(submitted?.state).toBe('submitted')

    const cancelWizId = generateUuidV7()
    const cancelWiz: AskWizardView = { ...wizard, wizard_id: cancelWizId, questions: [wizard.questions[0]] }
    await act(async () => {
      demo.p1b.openWizard(cancelWiz)
      useAppStore.getState().applyAskCollabStreamDelta({
        kind: 'question_wizard_opened',
        session_id: sessionId,
        turn_id: 'turn-cancel',
        wizard: cancelWiz,
        seq: 4,
      })
    })
    const cancelled = await act(async () => useAppStore.getState().cancelAskWizard(cancelWizId))
    expect(cancelled?.state).toBe('cancelled')
  })

  it('displays QuestionBubble provenance & kind badges, supports 1-click reply, and immediately evicts stale bubble_epoch', async () => {
    const demo = await setupDemoStore()
    const parentSessionId = generateUuidV7()
    const bubble1Id = generateUuidV7()
    const bubble2Id = generateUuidV7()

    const factualBubble: QuestionBubbleView = {
      bubble_id: bubble1Id,
      parent_session_id: parentSessionId,
      child_task_id: 'gtask-sub-1',
      bubble_epoch: 1,
      kind: 'factual_clarification',
      state: 'pending',
      question: 'Which SQLite table stores workspace approvals?',
      evidence_refs: [{ rel_path: 'crates/hex-daemon/src/transport/wire/mcp_manage.rs', line_start: 18 }],
      created_at_ms: Date.now(),
      updated_at_ms: Date.now(),
    }
    const decisionBubble: QuestionBubbleView = {
      bubble_id: bubble2Id,
      parent_session_id: parentSessionId,
      child_task_id: 'gtask-sub-2',
      bubble_epoch: 1,
      kind: 'product_or_risk_decision',
      state: 'pending',
      question: 'Should we rotate API tokens automatically on step-up?',
      created_at_ms: Date.now(),
      updated_at_ms: Date.now(),
    }

    await act(async () => {
      demo.p1b.openBubble(factualBubble)
      demo.p1b.openBubble(decisionBubble)
      useAppStore.getState().applyAskCollabStreamDelta({
        kind: 'question_bubble_opened',
        session_id: parentSessionId,
        bubble: factualBubble,
        seq: 1,
      })
      useAppStore.getState().applyAskCollabStreamDelta({
        kind: 'question_bubble_opened',
        session_id: parentSessionId,
        bubble: decisionBubble,
        seq: 2,
      })
    })

    const container = await mountNode(<NeedsYouView />)
    await flush()

    expect(container.querySelector(`[data-bubble-id="${bubble1Id}"]`)).not.toBeNull()
    expect(container.querySelector('[data-bubble-kind-badge="factual_clarification"]')).not.toBeNull()
    expect(container.querySelector('[data-bubble-kind-badge="product_or_risk_decision"]')).not.toBeNull()
    expect(
      container.querySelector(`[data-bubble-id="${bubble1Id}"] [data-bubble-provenance]`)?.textContent,
    ).toContain('gtask-sub-1')

    // Advance bubble_epoch for gtask-sub-1 -> immediately evicts epoch-1 bubble!
    const bubble1Epoch2Id = generateUuidV7()
    const newerBubble: QuestionBubbleView = {
      ...factualBubble,
      bubble_id: bubble1Epoch2Id,
      bubble_epoch: 2,
      question: 'Updated question at epoch 2',
    }
    await act(async () => {
      demo.p1b.openBubble(newerBubble)
      useAppStore.getState().applyAskCollabStreamDelta({
        kind: 'question_bubble_opened',
        session_id: parentSessionId,
        bubble: newerBubble,
        seq: 3,
      })
    })
    expect(container.querySelector(`[data-bubble-id="${bubble1Id}"]`)).toBeNull()
    expect(container.querySelector(`[data-bubble-id="${bubble1Epoch2Id}"]`)).not.toBeNull()

    // Reject stale reply targeting old epoch 1
    const staleReply = await act(async () =>
      useAppStore.getState().answerQuestionBubble(bubble1Id, 1, 'Stale answer'),
    )
    expect(staleReply).toBeNull()

    // 1-click reply to valid epoch 1 product_or_risk_decision bubble resolves & evicts it
    const replyInput = container.querySelector<HTMLTextAreaElement>(
      `[data-bubble-reply-input="${bubble2Id}"]`,
    )!
    await act(async () => {
      setNativeInputValue(replyInput, 'No, require explicit human confirmation first.')
    })
    await act(async () => {
      container.querySelector<HTMLButtonElement>(`[data-bubble-reply-btn="${bubble2Id}"]`)!.click()
    })
    await flush()
    expect(container.querySelector(`[data-bubble-id="${bubble2Id}"]`)).toBeNull()
  })
})

describe('P1-5 GroupTask Waiting Badge/Filter & Close-Guard Dialog (all 7 reasons)', () => {
  it('renders waiting badge/filter in BotsGroupsView and opens GroupTaskCloseGuardDialog with all 7 reasons and human-only force-close', async () => {
    const demo = await setupDemoStore()
    const group = useAppStore.getState().groups[0]!

    // Create a waiting task and register all 7 close-guard block reasons on it
    const waitingTask = await act(async () =>
      useAppStore.getState().createGroupTask({
        groupId: group.group_id,
        title: 'Await OAuth callback audit',
        status: 'waiting',
      }),
    )
    expect(waitingTask).not.toBeNull()
    const allSevenReasons: GroupTaskCloseBlockReason[] = [
      { kind: 'active_child_turns', count: 2 },
      { kind: 'unresolved_needs_you', count: 1 },
      { kind: 'unresolved_ask_wizards', count: 1 },
      { kind: 'unresolved_failed_branches', count: 3 },
      { kind: 'blocking_open_prs', count: 1 },
      { kind: 'last_linked_turn_not_completed' },
      { kind: 'dependency_query_failed', source: 'github_prs' },
    ]
    demo.p1b.setTaskCloseBlockers(waitingTask!.task_id, allSevenReasons)

    await act(async () => {
      useAppStore.getState().selectGroup(group.group_id)
    })

    const container = await mountNode(<BotsGroupsView />)
    await flush()

    // Zero native <select> in BotsGroupsView
    expect(container.querySelectorAll('select').length).toBe(0)

    // Filter by 'waiting' -> shows only waiting task with waiting badge
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-group-task-filter="waiting"]')!.click()
    })
    const rows = container.querySelectorAll('[data-group-task-row]')
    expect(rows.length).toBeGreaterThanOrEqual(1)
    expect(
      container.querySelector(`[data-group-task-row="${waitingTask!.task_id}"] [data-group-task-status-badge="waiting"]`),
    ).not.toBeNull()

    // Attempt normal close -> triggers GroupTaskCloseGuardDialog with all 7 reasons
    await act(async () => {
      container
        .querySelector<HTMLButtonElement>(`[data-group-task-close-btn="${waitingTask!.task_id}"]`)!
        .click()
    })
    await flush()

    const dialog = document.body.querySelector('[data-slot="group-task-close-guard-dialog"]')
    expect(dialog).not.toBeNull()
    expect(document.body.querySelector('[data-slot="dialog-overlay"]')).not.toBeNull()
    expect(dialog?.getAttribute('aria-modal')).toBe('true')
    for (const r of allSevenReasons) {
      expect(dialog?.querySelector(`[data-close-block-reason="${r.kind}"]`)).not.toBeNull()
    }
    expect(
      dialog?.querySelector('[data-close-block-reason="dependency_query_failed"]')?.getAttribute('data-fail-closed'),
    ).toBe('true')

    // Force-close submit button strictly disabled (aria-disabled="true" + inert click) on empty / whitespace-only reason
    const submitBtn = dialog!.querySelector<HTMLButtonElement>('[data-close-guard-force-submit]')!
    expect(submitBtn.getAttribute('aria-disabled')).toBe('true')
    const reasonInput = dialog!.querySelector<HTMLTextAreaElement>('[data-close-guard-reason-input]')!
    await act(async () => {
      setNativeInputValue(reasonInput, '   \n\t  ')
    })
    expect(submitBtn.getAttribute('aria-disabled')).toBe('true')
    await act(async () => {
      submitBtn.click()
    })
    expect(useAppStore.getState().groupTasksById[waitingTask!.task_id]?.status).toBe('waiting')

    // Bot actor MUST NEVER be allowed to force-close
    const botAttempt = await act(async () =>
      useAppStore.getState().forceCloseGroupTask({
        taskId: waitingTask!.task_id,
        expectedRev: waitingTask!.rev,
        targetStatus: 'done',
        forceReason: 'Bot override attempt',
        actor: 'bot',
      }),
    )
    expect(botAttempt).toBeNull()
    expect(useAppStore.getState().groupTasksById[waitingTask!.task_id]?.status).toBe('waiting')

    // Human force-close with non-empty reason succeeds & closes dialog
    await act(async () => {
      setNativeInputValue(reasonInput, 'Verified out-of-band with release owner')
    })
    expect(submitBtn.getAttribute('aria-disabled')).toBeNull()
    await act(async () => {
      submitBtn.click()
    })
    await flush()
    expect(document.body.querySelector('[data-slot="group-task-close-guard-dialog"]')).toBeNull()
    expect(useAppStore.getState().groupTasksById[waitingTask!.task_id]?.status).toBe('done')
  })

  it('handles cancel/dismiss cleanly on GroupTaskCloseGuardDialog without mutating task', async () => {
    await setupDemoStore()
    const onForceClose = vi.fn()
    const onDismiss = vi.fn()
    await mountNode(
      <GroupTaskCloseGuardDialog
        open
        task={{
          task_id: 'gtask-cancel-1',
          group_id: 'group-core',
          title: 'Blocked task',
          status: 'waiting',
          rev: 1,
          created_at_ms: 1,
          updated_at_ms: 1,
        }}
        targetStatus="done"
        reasons={[{ kind: 'dependency_query_failed', source: 'ci_checks' }]}
        errorMessage="Previous transient error"
        onForceClose={onForceClose}
        onDismiss={onDismiss}
      />,
    )
    const cancelBtn = document.body.querySelector<HTMLButtonElement>('[data-close-guard-cancel]')!
    await act(async () => {
      cancelBtn.click()
    })
    expect(onDismiss).toHaveBeenCalledTimes(1)
    expect(onForceClose).not.toHaveBeenCalled()
  })
})

describe('P1-B Race Guards, Busy Locks & Locale Integrity', () => {
  it('enforces duplicate-click busy lock and stale-client guard across slices', async () => {
    const demo1 = await setupDemoStore()
    await act(async () => {
      await useAppStore.getState().refreshExternalMcpServers(null)
    })

    // Duplicate-click busy lock on deleteExternalMcpServer
    let resolveDelete!: (val: { op: 'external_mcp_server_deleted'; server_id: string }) => void
    const cmdSpy = vi.spyOn(demo1, 'command').mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveDelete = resolve as typeof resolveDelete
        }),
    )

    const p1 = useAppStore.getState().deleteExternalMcpServer('ext-mcp-linear')
    const p2 = useAppStore.getState().deleteExternalMcpServer('ext-mcp-linear')
    expect(cmdSpy).toHaveBeenCalledTimes(1)
    expect(await p2).toBe(false)

    // Swap client before p1 resolves -> stale-client guard ignores old response
    const demo2 = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      useAppStore.setState({ client: demo2 })
    })
    resolveDelete({ op: 'external_mcp_server_deleted', server_id: 'ext-mcp-linear' })
    expect(await p1).toBe(false)
    await demo2.dispose()
  })

  it('has zero CJK leaks in en, es, fr, pt locales for all P1-B namespaces', () => {
    const cjkRe = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/
    const namespaces = [
      'externalMcp',
      'userHooks',
      'askWizard',
      'questionBubble',
      'groupTaskCloseGuard',
      'cliInterop',
    ] as const
    const nonCjkLocales = [
      ['en', enLocale],
      ['es', esLocale],
      ['fr', frLocale],
      ['pt', ptLocale],
    ] as const
    for (const [name, localeObj] of nonCjkLocales) {
      for (const ns of namespaces) {
        const serialized = JSON.stringify((localeObj as Record<string, unknown>)[ns] ?? {})
        expect(cjkRe.test(serialized), `CJK leak detected in ${name}.${ns}`).toBe(false)
      }
    }
    // N4: pt.json has zero English leftovers on previously flagged keys
    expect(ptLocale.externalMcp.era20251125).not.toContain('fallback')
    expect(ptLocale.userHooks.scopeWorkspace).not.toBe('Workspace')
  })
})

describe('P1-B R2 Root-Cause Closure Regressions (B1–B7 & N1–N5)', () => {
  it('B1: pairs beginNativePrompt and endNativePrompt on approveWorkspaceMcpConfig for both success and rejection', async () => {
    const demo = await setupDemoStore()
    await act(async () => {
      await useAppStore.getState().refreshExternalMcpServers(null)
    })
    const approval = useAppStore.getState().mcpWorkspaceApprovals[0]!

    const beginSpy = vi.fn()
    const endSpy = vi.fn()
    const origBegin = useAppStore.getState().beginNativePrompt
    const origEnd = useAppStore.getState().endNativePrompt
    useAppStore.setState({
      beginNativePrompt: () => {
        beginSpy()
        origBegin()
      },
      endNativePrompt: () => {
        endSpy()
        origEnd()
      },
    })

    // 1) Success path
    const approved = await act(async () =>
      useAppStore
        .getState()
        .approveWorkspaceMcpConfig(approval.workspace_scope_id, approval.rel_path, approval.sha256),
    )
    expect(approved?.status).toBe('approved')
    expect(beginSpy).toHaveBeenCalledTimes(1)
    expect(endSpy).toHaveBeenCalledTimes(1)

    // 2) Rejected / user_cancelled path
    vi.spyOn(demo, 'nativeCommand').mockRejectedValueOnce({
      code: 'user_cancelled',
      message: 'Cancelled by user',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    const failed = await act(async () =>
      useAppStore
        .getState()
        .approveWorkspaceMcpConfig(approval.workspace_scope_id, approval.rel_path, approval.sha256),
    )
    expect(failed).toBeNull()
    expect(beginSpy).toHaveBeenCalledTimes(2)
    expect(endSpy).toHaveBeenCalledTimes(2)
  })

  it('B2: ignores late resolved and late rejected saveAskWizardDraft after submit, cancel, or terminal stream event', async () => {
    const demo = await setupDemoStore()
    const sessionId = useAppStore.getState().activeSessionId!
    const makeWizard = (id: string): AskWizardView => ({
      wizard_id: id,
      session_id: sessionId,
      turn_id: 'turn-b2',
      state: 'pending',
      questions: [
        {
          question_id: 'q1',
          header: 'Scope',
          prompt: 'Pick one',
          multi_select: false,
          allow_custom_text: true,
          options: [{ option_id: 'a', label: 'A', description: null, recommended: true }],
        },
      ],
      draft_answers: [],
      expires_at_ms: Date.now() + 60_000,
      created_at_ms: Date.now(),
      updated_at_ms: Date.now(),
    })

    // Case 1: saveAskWizardDraft in-flight -> submitAskWizard completes -> late save resolves
    const wizSubmitId = generateUuidV7()
    const wizSubmit = makeWizard(wizSubmitId)
    await act(async () => {
      demo.p1b.openWizard(wizSubmit)
      useAppStore.getState().applyAskCollabStreamDelta({
        kind: 'question_wizard_opened',
        session_id: sessionId,
        turn_id: 'turn-b2',
        wizard: wizSubmit,
        seq: 1,
      })
      useAppStore.getState().updateAskWizardDraft(wizSubmitId, {
        question_id: 'q1',
        selected_option_ids: ['a'],
        custom_text: null,
      })
    })

    let resolveLateSave!: (val: { op: 'ask_wizard_updated'; wizard: AskWizardView }) => void
    let rejectLateSave!: (err: unknown) => void
    const origCmd = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation((req) => {
      if (req.op === 'save_ask_wizard_draft' && req.wizard_id === wizSubmitId) {
        return new Promise((resolve) => {
          resolveLateSave = resolve as typeof resolveLateSave
        })
      }
      if (req.op === 'save_ask_wizard_draft') {
        return new Promise((_, reject) => {
          rejectLateSave = reject
        })
      }
      return origCmd(req)
    })

    const savePromise1 = useAppStore.getState().saveAskWizardDraft(wizSubmitId)
    const submitted = await act(async () => useAppStore.getState().submitAskWizard(wizSubmitId))
    expect(submitted?.state).toBe('submitted')
    resolveLateSave({
      op: 'ask_wizard_updated',
      wizard: { ...wizSubmit, state: 'drafted' },
    })
    await act(async () => {
      await savePromise1
    })
    expect(useAppStore.getState().askWizardsById[wizSubmitId]?.state).toBe('submitted')
    expect(useAppStore.getState().askWizardErrorById[wizSubmitId]).toBeNull()

    // Case 2: saveAskWizardDraft in-flight -> cancelAskWizard completes -> late save rejects
    const wizCancelId = generateUuidV7()
    const wizCancel = makeWizard(wizCancelId)
    await act(async () => {
      demo.p1b.openWizard(wizCancel)
      useAppStore.getState().applyAskCollabStreamDelta({
        kind: 'question_wizard_opened',
        session_id: sessionId,
        turn_id: 'turn-b2',
        wizard: wizCancel,
        seq: 2,
      })
    })
    const savePromise2 = useAppStore.getState().saveAskWizardDraft(wizCancelId)
    const cancelled = await act(async () => useAppStore.getState().cancelAskWizard(wizCancelId))
    expect(cancelled?.state).toBe('cancelled')
    rejectLateSave({
      code: 'conflict',
      message: 'Wizard already closed',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    await act(async () => {
      await savePromise2
    })
    expect(useAppStore.getState().askWizardsById[wizCancelId]?.state).toBe('cancelled')
    expect(useAppStore.getState().askWizardErrorById[wizCancelId]).toBeNull()

    // Case 3: saveAskWizardDraft in-flight -> terminal stream event (`expired_to_needs_you`) arrives -> late save rejects
    const wizExpireId = generateUuidV7()
    const wizExpire = makeWizard(wizExpireId)
    await act(async () => {
      demo.p1b.openWizard(wizExpire)
      useAppStore.getState().applyAskCollabStreamDelta({
        kind: 'question_wizard_opened',
        session_id: sessionId,
        turn_id: 'turn-b2',
        wizard: wizExpire,
        seq: 3,
      })
    })
    const savePromise3 = useAppStore.getState().saveAskWizardDraft(wizExpireId)
    await act(async () => {
      useAppStore.getState().applyAskCollabStreamDelta({
        kind: 'question_wizard_updated',
        session_id: sessionId,
        wizard_id: wizExpireId,
        state: 'expired_to_needs_you',
        needs_you_item_id: 'ny-b2-exp',
        seq: 4,
      })
    })
    rejectLateSave({
      code: 'conflict',
      message: 'Expired wizard',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    await act(async () => {
      await savePromise3
    })
    expect(useAppStore.getState().askWizardsById[wizExpireId]?.state).toBe('expired_to_needs_you')
    expect(useAppStore.getState().askWizardErrorById[wizExpireId]).toBeUndefined()
  })

  it('B3 & N2: hydrates AskWizards on NeedsYouView mount & session load, allows resuming expired_to_needs_you drafts without jump CTA, and exposes a11y roles/buttons', async () => {
    const demo = await setupDemoStore()
    const sessionId = useAppStore.getState().activeSessionId!
    const wizId = generateUuidV7()
    const expiredWiz: AskWizardView = {
      wizard_id: wizId,
      session_id: sessionId,
      turn_id: 'turn-b3',
      state: 'expired_to_needs_you',
      needs_you_item_id: 'ny-b3-1',
      questions: [
        {
          question_id: 'q1',
          header: 'Deployment window',
          prompt: 'When should we deploy?',
          multi_select: false,
          allow_custom_text: true,
          options: [
            { option_id: 'now', label: 'Deploy now', description: null, recommended: true },
            { option_id: 'later', label: 'Wait until morning', description: null, recommended: false },
          ],
        },
        {
          question_id: 'q2',
          header: 'Checks',
          prompt: 'Select post-deploy checks',
          multi_select: true,
          allow_custom_text: false,
          options: [
            { option_id: 'smoke', label: 'Smoke test', description: null, recommended: true },
          ],
        },
      ],
      draft_answers: [
        { question_id: 'q1', selected_option_ids: ['now'], custom_text: 'Keep canary at 10%' },
      ],
      expires_at_ms: Date.now() - 1_000,
      created_at_ms: Date.now(),
      updated_at_ms: Date.now(),
    }
    demo.p1b.openWizard(expiredWiz)

    // Hydrate via selectSession (session load path)
    await act(async () => {
      await useAppStore.getState().selectSession(sessionId)
    })
    await flush()
    expect(useAppStore.getState().askWizardsById[wizId]?.state).toBe('expired_to_needs_you')

    // Clear store wizards, then mount NeedsYouView -> hydrates via refreshAskWizards on mount
    await act(async () => {
      useAppStore.getState().resetAskCollabState()
    })
    expect(useAppStore.getState().askWizardsById[wizId]).toBeUndefined()

    const cmdSpy = vi.spyOn(demo, 'command')
    const container = await mountNode(<NeedsYouView />)
    await flush()

    const card = container.querySelector(`[data-wizard-id="${wizId}"]`)
    expect(card).not.toBeNull()
    // On needs_you surface, redundant "Open in Needs You" jump button MUST be hidden
    expect(card?.querySelector('[data-wizard-open-needs-you]')).toBeNull()
    // N2: single-select option container has role="radiogroup" + aria-label
    const radioGroup = card?.querySelector('[role="radiogroup"]')
    expect(radioGroup?.getAttribute('aria-label')).toBe('Deployment window')

    // Preserved custom draft is intact and editable
    const customInput = card!.querySelector<HTMLTextAreaElement>('[data-wizard-custom-input="q1"]')!
    expect(customInput.value).toBe('Keep canary at 10%')
    expect(customInput.disabled).toBe(false)

    // Step to Q2 (multi_select -> role="group") without sending save_ask_wizard_draft on expired_to_needs_you
    await act(async () => {
      card!.querySelector<HTMLButtonElement>('[data-wizard-next-btn]')!.click()
    })
    expect(card?.querySelector('[role="group"]')?.getAttribute('aria-label')).toBe('Checks')
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'save_ask_wizard_draft')).toBe(false)

    // Select Q2 option and submit expired wizard cleanly from NeedsYouView
    await act(async () => {
      card!.querySelector<HTMLButtonElement>('[data-wizard-option="smoke"]')!.click()
    })
    const submitBtn = card!.querySelector<HTMLButtonElement>('[data-wizard-submit-btn]')!
    expect(submitBtn.getAttribute('aria-disabled')).toBeNull()
    await act(async () => {
      submitBtn.click()
    })
    await flush()
    expect(useAppStore.getState().askWizardsById[wizId]?.state).toBe('submitted')

    // N2: QuestionBubbleCard renders clickable evidence refs as accessible <button type="button">
    const onOpenFile = vi.fn()
    const bubbleContainer = await mountNode(
      <QuestionBubbleCard
        bubble={{
          bubble_id: generateUuidV7(),
          parent_session_id: sessionId,
          child_task_id: 'gtask-n2',
          bubble_epoch: 1,
          kind: 'factual_clarification',
          state: 'pending',
          question: 'Verify line 42?',
          evidence_refs: [{ rel_path: 'src/app.ts', line_start: 42 }],
          created_at_ms: Date.now(),
          updated_at_ms: Date.now(),
        }}
        onOpenFile={onOpenFile}
      />,
    )
    const evBtn = bubbleContainer.querySelector<HTMLButtonElement>('[data-bubble-evidence-btn="src/app.ts-0"]')
    expect(evBtn).not.toBeNull()
    expect(evBtn?.tagName).toBe('BUTTON')
    expect(evBtn?.type).toBe('button')
    await act(async () => {
      evBtn!.click()
    })
    expect(onOpenFile).toHaveBeenCalledWith('src/app.ts', 42)
  })

  it('B4: resets P1-B slices on disposeTransport and resync, clearing stale bubble epochs and close-guard state while refreshing active session', async () => {
    const demo = await setupDemoStore()
    const sessionId = useAppStore.getState().activeSessionId!
    const wizId = generateUuidV7()
    const bubbleId = generateUuidV7()

    // Seed transient state across all 3 P1-B slices
    demo.p1b.openWizard({
      wizard_id: wizId,
      session_id: sessionId,
      turn_id: 'turn-b4',
      state: 'pending',
      questions: [
        {
          question_id: 'q1',
          header: 'H',
          prompt: 'P',
          multi_select: false,
          allow_custom_text: false,
          options: [{ option_id: 'o1', label: 'O1', description: null, recommended: true }],
        },
      ],
      draft_answers: [],
      expires_at_ms: Date.now() + 60_000,
      created_at_ms: Date.now(),
      updated_at_ms: Date.now(),
    })
    demo.p1b.openBubble({
      bubble_id: bubbleId,
      parent_session_id: sessionId,
      child_task_id: 'gtask-b4',
      bubble_epoch: 1,
      kind: 'factual_clarification',
      state: 'pending',
      question: 'Fresh bubble after resync',
      created_at_ms: Date.now(),
      updated_at_ms: Date.now(),
    })

    await act(async () => {
      await useAppStore.getState().refreshExternalMcpServers(null)
      useAppStore.setState({
        groupTaskCloseGuard: {
          task: {
            task_id: 'gtask-stale-guard',
            group_id: 'group-core',
            title: 'Stale guard',
            status: 'waiting',
            rev: 1,
            created_at_ms: 1,
            updated_at_ms: 1,
          },
          targetStatus: 'done',
          reasons: [{ kind: 'active_child_turns', count: 1 }],
          errorMessage: null,
        },
        questionBubbleMaxEpochByTask: { [`${sessionId}::gtask-b4`]: 99 },
      })
    })

    // Trigger resync via DemoTransport's registered resync handler
    const resyncHandler = (demo as unknown as { resyncHandler: ((n: { reason: string }) => Promise<void>) | null })
      .resyncHandler
    expect(resyncHandler).not.toBeNull()
    await act(async () => {
      await resyncHandler!({ reason: 'daemon_reconnected' })
    })
    await flush()

    // Close-guard cleared, stale epoch watermark (99) cleared so fresh epoch-1 bubble & wizard hydrated!
    expect(useAppStore.getState().groupTaskCloseGuard).toBeNull()
    expect(useAppStore.getState().askWizardsById[wizId]).toBeDefined()
    expect(useAppStore.getState().questionBubblesById[bubbleId]?.bubble_epoch).toBe(1)

    // disposeTransport clears all 3 slices cleanly
    await act(async () => {
      await useAppStore.getState().disposeTransport()
    })
    expect(useAppStore.getState().externalMcpServers).toEqual([])
    expect(useAppStore.getState().userHooks).toEqual([])
    expect(useAppStore.getState().askWizardsById).toEqual({})
    expect(useAppStore.getState().questionBubblesById).toEqual({})
    expect(useAppStore.getState().groupTasksById).toEqual({})
    expect(useAppStore.getState().groupTaskCloseGuard).toBeNull()
  })

  it('B5: invalidates in-flight MCP and User Hooks list refreshes when a mutation commits first', async () => {
    const demo = await setupDemoStore()
    await act(async () => {
      await useAppStore.getState().refreshExternalMcpServers(null)
      await useAppStore.getState().refreshUserHooks(null)
    })

    const origQuery = demo.query.bind(demo)
    let resolveStaleMcpList!: (val: QueryResponse) => void
    let resolveStaleHooksList!: (val: QueryResponse) => void
    vi.spyOn(demo, 'query').mockImplementation((req) => {
      if (req.op === 'list_external_mcp_servers') {
        return new Promise<QueryResponse>((resolve) => {
          resolveStaleMcpList = resolve
        })
      }
      if (req.op === 'list_user_hooks') {
        return new Promise<QueryResponse>((resolve) => {
          resolveStaleHooksList = resolve
        })
      }
      return origQuery(req)
    })

    // Start in-flight list refreshes
    const mcpListP = useAppStore.getState().refreshExternalMcpServers(null)
    const hooksListP = useAppStore.getState().refreshUserHooks(null)

    // Commit mutations first
    const savedMcp = await act(async () =>
      useAppStore.getState().upsertExternalMcpServer({
        server_id: null,
        display_name: 'Fresh MCP Server',
        transport_kind: 'streamable_http',
        endpoint_or_cmd: 'https://fresh.mcp.example/v1',
        args: [],
        env_keys: [],
        oauth_secret_ref: null,
        protocol_era: 'era20260728',
        workspace_scope_id: null,
        enabled: true,
      }),
    )
    const savedHook = await act(async () =>
      useAppStore.getState().upsertUserHook({
        hook_id: 'hook-b5-fresh',
        scope: { kind: 'user_global' },
        event: 'pre_tool_use',
        tool_matcher_glob: 'bash*',
        path_matcher_glob: null,
        command: '/usr/local/bin/fresh-hook',
        args: [],
        timeout_ms: 4000,
        on_failure: 'fail_closed',
        run_async: false,
        enabled: true,
        expected_digest: null,
        description: null,
      }),
    )
    expect(savedMcp).not.toBeNull()
    expect(savedHook).not.toBeNull()

    // Now resolve stale list responses (empty arrays) -> MUST NOT overwrite mutated state!
    resolveStaleMcpList({ op: 'external_mcp_server_list', servers: [], workspace_approvals: [] })
    resolveStaleHooksList({ op: 'user_hook_list', hooks: [], workspace_approvals: [] })
    await act(async () => {
      await Promise.all([mcpListP, hooksListP])
    })

    expect(
      useAppStore.getState().externalMcpServers.some((s) => s.server_id === savedMcp!.server_id),
    ).toBe(true)
    expect(useAppStore.getState().userHooks.some((h) => h.hook_id === 'hook-b5-fresh')).toBe(true)
  })

  it('B6 & N1: preserves workspace_scope_id and expected_digest when editing, blocks plaintext secretRefLabel, and rejects stdio OAuth revoke', async () => {
    const demo = await setupDemoStore()
    await act(async () => {
      await useAppStore.getState().upsertExternalMcpServer({
        server_id: 'ext-mcp-ws-scoped',
        display_name: 'Scoped Remote',
        transport_kind: 'streamable_http',
        endpoint_or_cmd: 'https://scoped.example.com/mcp',
        args: [],
        env_keys: [],
        oauth_secret_ref: null,
        protocol_era: 'era20260728',
        workspace_scope_id: 'ws_pinned_scope_42',
        enabled: true,
      })
    })

    const mcpContainer = await mountNode(<ExternalMcpSection />)
    await flush()

    // N1: revokeExternalMcpOAuth rejects stdio server symmetrically without calling command
    const stdioSrv = useAppStore.getState().externalMcpServers.find((s) => s.transport_kind === 'stdio')!
    const cmdSpy = vi.spyOn(demo, 'command')
    const revokedStdio = await act(async () =>
      useAppStore.getState().revokeExternalMcpOAuth(stdioSrv.server_id),
    )
    expect(revokedStdio).toBe(false)
    expect(cmdSpy).not.toHaveBeenCalled()
    expect(useAppStore.getState().mcpOAuthNoticeByServer[stdioSrv.server_id]?.code).toBe(
      'validation_failed',
    )

    // Edit workspace-scoped MCP server -> first test N1 plaintext secretRefLabel rejection, then save cleanly and assert workspace_scope_id preserved
    await act(async () => {
      mcpContainer
        .querySelector<HTMLButtonElement>('[data-ext-mcp-edit="ext-mcp-ws-scoped"]')!
        .click()
    })
    await act(async () => {
      mcpContainer.querySelector<HTMLButtonElement>('[data-ext-mcp-secretref-switch]')!.click()
    })
    const labelInput = mcpContainer.querySelector<HTMLInputElement>('[data-ext-mcp-secretref-label]')!
    await act(async () => {
      setNativeInputValue(labelInput, 'ghp_1234567890abcdef1234567890abcdef1234')
    })
    await act(async () => {
      mcpContainer.querySelector<HTMLButtonElement>('[data-ext-mcp-save-btn]')!.click()
    })
    expect(mcpContainer.querySelector('[data-ext-mcp-form-error]')).not.toBeNull()

    // Replace with clean vault label and save -> workspace_scope_id preserved verbatim
    await act(async () => {
      setNativeInputValue(labelInput, 'keychain:scoped-remote')
    })
    await act(async () => {
      mcpContainer.querySelector<HTMLButtonElement>('[data-ext-mcp-save-btn]')!.click()
    })
    await flush()
    const editedMcp = useAppStore
      .getState()
      .externalMcpServers.find((s) => s.server_id === 'ext-mcp-ws-scoped')
    expect(editedMcp?.workspace_scope_id).toBe('ws_pinned_scope_42')
    expect(editedMcp?.oauth_secret_ref?.redacted_label).toBe('keychain:scoped-remote')

    // B6: Edit digest-pinned User Hook -> expected_digest preserved verbatim
    const pinnedSha = 'ab'.repeat(32)
    await act(async () => {
      await useAppStore.getState().upsertUserHook({
        hook_id: 'hook-pinned-digest',
        scope: { kind: 'user_global' },
        event: 'pre_tool_use',
        tool_matcher_glob: 'bash*',
        path_matcher_glob: null,
        command: '/usr/local/bin/check',
        args: [],
        timeout_ms: 5000,
        on_failure: 'fail_closed',
        run_async: false,
        enabled: true,
        expected_digest: pinnedSha,
        description: 'Initial',
      })
    })
    await unmountNode()
    const hookContainer = await mountNode(<UserHooksSection />)
    await flush()
    await act(async () => {
      hookContainer
        .querySelector<HTMLButtonElement>('[data-user-hook-edit="hook-pinned-digest"]')!
        .click()
    })
    const descInput = hookContainer.querySelector<HTMLInputElement>('[data-hook-description-input]')!
    await act(async () => {
      setNativeInputValue(descInput, 'Updated description')
    })
    await act(async () => {
      hookContainer.querySelector<HTMLButtonElement>('[data-user-hook-save-btn]')!.click()
    })
    await flush()
    const editedHook = useAppStore
      .getState()
      .userHooks.find((h) => h.hook_id === 'hook-pinned-digest')
    expect(editedHook?.expected_digest).toBe(pinnedSha)
    expect(editedHook?.description).toBe('Updated description')
  })

  it('B7 & N3: enforces UTF-8 512-byte force_reason guard (172 CJK chars rejected), syncs rev & audit comment on force-close, and parses prefixed JSON close-guard errors', async () => {
    // N3: prefixed JSON parsing
    const prefixed = parseGroupTaskCloseBlockReasons({
      code: 'conflict',
      message: 'close_guard blocked: {"close_guard_reasons":[{"kind":"blocking_open_prs","count":2}]}',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    expect(prefixed).toEqual([{ kind: 'blocking_open_prs', count: 2 }])

    const demo = await setupDemoStore()
    const group = useAppStore.getState().groups[0]!
    const task = await act(async () =>
      useAppStore.getState().createGroupTask({
        groupId: group.group_id,
        title: 'Audit byte limit task',
        status: 'waiting',
      }),
    )
    expect(task).not.toBeNull()
    const initialRev = task!.rev
    demo.p1b.setTaskCloseBlockers(task!.task_id, [{ kind: 'active_child_turns', count: 1 }])

    // 172 CJK characters = 516 UTF-8 bytes (> 512) -> dialog disables submit and shows error; slice also rejects
    const cjkTooLong = '测'.repeat(172)
    expect(new TextEncoder().encode(cjkTooLong).length).toBe(516)
    const onForceClose = vi.fn()
    await mountNode(
      <GroupTaskCloseGuardDialog
        open
        task={task!}
        targetStatus="done"
        reasons={[{ kind: 'active_child_turns', count: 1 }]}
        onForceClose={onForceClose}
        onDismiss={vi.fn()}
      />,
    )
    const reasonInput = document.body.querySelector<HTMLTextAreaElement>('[data-close-guard-reason-input]')!
    const submitBtn = document.body.querySelector<HTMLButtonElement>('[data-close-guard-force-submit]')!
    await act(async () => {
      setNativeInputValue(reasonInput, cjkTooLong)
    })
    expect(submitBtn.getAttribute('aria-disabled')).toBe('true')
    expect(document.body.querySelector('[data-close-guard-error]')).not.toBeNull()
    await act(async () => {
      submitBtn.click()
    })
    expect(onForceClose).not.toHaveBeenCalled()

    const sliceRejected = await act(async () =>
      useAppStore.getState().forceCloseGroupTask({
        taskId: task!.task_id,
        expectedRev: initialRev,
        targetStatus: 'done',
        forceReason: cjkTooLong,
      }),
    )
    expect(sliceRejected).toBeNull()

    // 170 CJK characters = 510 UTF-8 bytes (<= 512) -> succeeds, atomically updates rev & comment_count, and syncs audit comment!
    const cjkValid = '测'.repeat(170)
    expect(new TextEncoder().encode(cjkValid).length).toBe(510)
    const closed = await act(async () =>
      useAppStore.getState().forceCloseGroupTask({
        taskId: task!.task_id,
        expectedRev: initialRev,
        targetStatus: 'done',
        forceReason: cjkValid,
      }),
    )
    await flush()
    expect(closed).not.toBeNull()
    expect(closed!.status).toBe('done')
    // DemoTransport bumped rev for update + audit comment atomically (>= initialRev + 2) and comment_count >= 1
    expect(closed!.rev).toBeGreaterThanOrEqual(initialRev + 2)
    expect(closed!.comment_count).toBeGreaterThanOrEqual(1)
    const syncedComments = useAppStore.getState().groupTaskCommentsByTask[task!.task_id]?.comments ?? []
    expect(syncedComments.some((c) => c.body.includes(cjkValid))).toBe(true)
  })

  it('N5: TauriTransport.startMcpOAuth invokes hex_mcp_oauth_start with exact args and maps errors including user_cancelled', async () => {
    const invoke = vi.fn()
    const fakeBridge: TauriBridge = {
      invoke,
      listen: vi.fn().mockResolvedValue(() => {}),
    }
    const transport = new TauriTransport(fakeBridge)

    invoke.mockResolvedValueOnce({
      server_id: 'srv-oauth-1',
      authorize_url: 'https://auth.example.com/authorize',
      redirect_uri: 'http://127.0.0.1:41234/cb',
      expires_at_ms: 1_900_000_000_000,
    })
    const okRes = await transport.startMcpOAuth({
      serverId: 'srv-oauth-1',
      extraScopes: ['repo:read', 'issues:write'],
    })
    expect(invoke).toHaveBeenCalledWith(
      'hex_mcp_oauth_start',
      {
        serverId: 'srv-oauth-1',
        extraScopes: ['repo:read', 'issues:write'],
      },
      { headers: { 'X-Hexagon-Locale': expect.any(String) } },
    )
    expect(okRes.server_id).toBe('srv-oauth-1')

    // user_cancelled mapping
    invoke.mockRejectedValueOnce({
      code: 'user_cancelled',
      message: 'User cancelled browser sign-in',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    await expect(transport.startMcpOAuth({ serverId: 'srv-oauth-1' })).rejects.toMatchObject({
      protocolError: { code: 'user_cancelled', retryable: false },
    })

    // generic error mapping
    invoke.mockRejectedValueOnce('network unreachable')
    await expect(transport.startMcpOAuth({ serverId: 'srv-oauth-1' })).rejects.toMatchObject({
      protocolError: { message: 'network unreachable' },
    })
    await transport.dispose()
  })

  it('msg_fe44498404a4: aligns manual Stdio enable (upsert_external_mcp_server) & approve_workspace_mcp_config native routing, prompt pairing, and forged receipt blocking', async () => {
    const demo = await setupDemoStore()

    // 1) Pure channel routing predicate & forged-receipt invariants
    const enabledStdioInput = {
      server_id: null,
      display_name: 'Local Stdio Tool',
      transport_kind: 'stdio' as const,
      endpoint_or_cmd: '/usr/local/bin/stdio-mcp',
      args: ['--stdio'],
      env_keys: [],
      oauth_secret_ref: null,
      protocol_era: 'auto' as const,
      workspace_scope_id: null,
      enabled: true,
    }
    const disabledStdioInput = { ...enabledStdioInput, enabled: false }
    const enabledRemoteInput = {
      ...enabledStdioInput,
      display_name: 'Remote HTTPS MCP',
      transport_kind: 'streamable_http' as const,
      endpoint_or_cmd: 'https://remote.example.com/mcp',
      args: [],
      enabled: true,
    }

    expect(shouldRouteUpsertExternalMcpNative(enabledStdioInput)).toBe(true)
    expect(shouldRouteUpsertExternalMcpNative(disabledStdioInput)).toBe(false)
    expect(shouldRouteUpsertExternalMcpNative(enabledRemoteInput)).toBe(false)

    // Enabled Stdio -> hex_native_command ONLY
    expect(() =>
      assertCommandChannelAllowed('hex_command', {
        op: 'upsert_external_mcp_server',
        input: enabledStdioInput,
        host_approval_receipt_id: null,
      }),
    ).toThrow(/hex_native_command/)
    expect(() =>
      assertCommandChannelAllowed('hex_native_command', {
        op: 'upsert_external_mcp_server',
        input: enabledStdioInput,
        host_approval_receipt_id: null,
      }),
    ).not.toThrow()

    // Disabled Stdio & Remote HTTP -> hex_command ONLY (rejected on hex_native_command)
    expect(() =>
      assertCommandChannelAllowed('hex_command', {
        op: 'upsert_external_mcp_server',
        input: disabledStdioInput,
        host_approval_receipt_id: null,
      }),
    ).not.toThrow()
    expect(() =>
      assertCommandChannelAllowed('hex_native_command', {
        op: 'upsert_external_mcp_server',
        input: disabledStdioInput,
        host_approval_receipt_id: null,
      }),
    ).toThrow(/transport_kind=stdio and enabled=true/)
    expect(() =>
      assertCommandChannelAllowed('hex_command', {
        op: 'upsert_external_mcp_server',
        input: enabledRemoteInput,
        host_approval_receipt_id: null,
      }),
    ).not.toThrow()
    expect(() =>
      assertCommandChannelAllowed('hex_native_command', {
        op: 'upsert_external_mcp_server',
        input: enabledRemoteInput,
        host_approval_receipt_id: null,
      }),
    ).toThrow(/transport_kind=stdio and enabled=true/)

    // Forged host_approval_receipt_id rejected on both channels
    const forgedStdio = {
      op: 'upsert_external_mcp_server' as const,
      input: enabledStdioInput,
      host_approval_receipt_id: 'forged-receipt-stdio',
    }
    expect(hasForgedHostReceipt(forgedStdio)).toBe(true)
    expect(() => assertCommandChannelAllowed('hex_native_command', forgedStdio)).toThrow(/forged/i)
    expect(() => assertCommandChannelAllowed('hex_command', forgedStdio)).toThrow(/forged/i)
    expect(normalizeCommandForWire(forgedStdio)).toMatchObject({ host_approval_receipt_id: null })

    // 2) Store slice routing + paired beginNativePrompt / endNativePrompt
    const beginSpy = vi.fn()
    const endSpy = vi.fn()
    const origBegin = useAppStore.getState().beginNativePrompt
    const origEnd = useAppStore.getState().endNativePrompt
    useAppStore.setState({
      beginNativePrompt: () => {
        beginSpy()
        origBegin()
      },
      endNativePrompt: () => {
        endSpy()
        origEnd()
      },
    })

    const cmdSpy = vi.spyOn(demo, 'command')
    const nativeSpy = vi.spyOn(demo, 'nativeCommand')

    // Manual Stdio enable -> routes via nativeCommand + paired begin/endNativePrompt
    const savedStdio = await act(async () =>
      useAppStore.getState().upsertExternalMcpServer(enabledStdioInput),
    )
    expect(savedStdio?.enabled).toBe(true)
    expect(nativeSpy).toHaveBeenCalledTimes(1)
    expect(cmdSpy).not.toHaveBeenCalled()
    expect(beginSpy).toHaveBeenCalledTimes(1)
    expect(endSpy).toHaveBeenCalledTimes(1)

    // Manual Stdio enable cancelled -> nativeCommand rejects, endNativePrompt still runs in finally
    nativeSpy.mockRejectedValueOnce({
      code: 'user_cancelled',
      message: 'User cancelled native Stdio confirmation',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    const cancelledStdio = await act(async () =>
      useAppStore.getState().upsertExternalMcpServer({
        ...enabledStdioInput,
        server_id: savedStdio!.server_id,
      }),
    )
    expect(cancelledStdio).toBeNull()
    expect(beginSpy).toHaveBeenCalledTimes(2)
    expect(endSpy).toHaveBeenCalledTimes(2)

    // Disabling Stdio & saving enabled Remote HTTP -> route via client.command ONLY (no native prompt)
    const disabledStdio = await act(async () =>
      useAppStore.getState().upsertExternalMcpServer({
        ...disabledStdioInput,
        server_id: savedStdio!.server_id,
      }),
    )
    expect(disabledStdio?.enabled).toBe(false)
    const savedRemote = await act(async () =>
      useAppStore.getState().upsertExternalMcpServer(enabledRemoteInput),
    )
    expect(savedRemote?.transport_kind).toBe('streamable_http')
    expect(cmdSpy).toHaveBeenCalledTimes(2)
    expect(nativeSpy).toHaveBeenCalledTimes(2)
    expect(beginSpy).toHaveBeenCalledTimes(2)
    expect(endSpy).toHaveBeenCalledTimes(2)
  })

  it('P1B-UI-SYNC: routes approve_workspace_hook_config, enabled upsert_user_hook, and force-close update_group_task via nativeCommand with paired prompts and forged-receipt rejection', async () => {
    const demo = await setupDemoStore()
    await act(async () => {
      await useAppStore.getState().refreshUserHooks(null)
    })

    const beginSpy = vi.fn()
    const endSpy = vi.fn()
    const origBegin = useAppStore.getState().beginNativePrompt
    const origEnd = useAppStore.getState().endNativePrompt
    useAppStore.setState({
      beginNativePrompt: () => {
        beginSpy()
        origBegin()
      },
      endNativePrompt: () => {
        endSpy()
        origEnd()
      },
    })

    const cmdSpy = vi.spyOn(demo, 'command')
    const nativeSpy = vi.spyOn(demo, 'nativeCommand')

    // 1) approve_workspace_hook_config -> ALWAYS nativeCommand + paired begin/endNativePrompt (success & rejection)
    const hookApproval = useAppStore.getState().hookWorkspaceApprovals[0]!
    const approved = await act(async () =>
      useAppStore
        .getState()
        .approveWorkspaceHookConfig(
          hookApproval.workspace_scope_id,
          hookApproval.rel_path,
          hookApproval.sha256,
        ),
    )
    expect(approved?.status).toBe('approved')
    expect(nativeSpy).toHaveBeenLastCalledWith(
      expect.objectContaining({
        op: 'approve_workspace_hook_config',
        host_approval_receipt_id: null,
      }),
    )
    expect(cmdSpy).not.toHaveBeenCalledWith(
      expect.objectContaining({ op: 'approve_workspace_hook_config' }),
    )
    expect(beginSpy).toHaveBeenCalledTimes(1)
    expect(endSpy).toHaveBeenCalledTimes(1)

    nativeSpy.mockRejectedValueOnce({
      code: 'user_cancelled',
      message: 'User cancelled workspace hook approval',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    const cancelledHookApproval = await act(async () =>
      useAppStore
        .getState()
        .approveWorkspaceHookConfig(
          hookApproval.workspace_scope_id,
          hookApproval.rel_path,
          hookApproval.sha256,
        ),
    )
    expect(cancelledHookApproval).toBeNull()
    expect(beginSpy).toHaveBeenCalledTimes(2)
    expect(endSpy).toHaveBeenCalledTimes(2)

    // 2) upsert_user_hook -> enabled uses nativeCommand + paired prompts; disabled uses command (0 native prompts)
    const enabledHookSpec = {
      hook_id: 'hook-p1b-sync-enabled',
      scope: { kind: 'user_global' as const },
      event: 'pre_tool_use' as const,
      tool_matcher_glob: 'bash*',
      path_matcher_glob: null,
      command: '/usr/local/bin/check',
      args: [],
      timeout_ms: 4000,
      on_failure: 'fail_closed' as const,
      run_async: false,
      enabled: true,
    }
    expect(shouldRouteUpsertUserHookNative(enabledHookSpec)).toBe(true)
    const savedEnabledHook = await act(async () =>
      useAppStore.getState().upsertUserHook(enabledHookSpec),
    )
    expect(savedEnabledHook?.enabled).toBe(true)
    expect(beginSpy).toHaveBeenCalledTimes(3)
    expect(endSpy).toHaveBeenCalledTimes(3)

    nativeSpy.mockRejectedValueOnce({
      code: 'user_cancelled',
      message: 'User cancelled hook enable',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    const cancelledEnabledHook = await act(async () =>
      useAppStore.getState().upsertUserHook({ ...enabledHookSpec, hook_id: 'hook-p1b-sync-cancel' }),
    )
    expect(cancelledEnabledHook).toBeNull()
    expect(beginSpy).toHaveBeenCalledTimes(4)
    expect(endSpy).toHaveBeenCalledTimes(4)

    const disabledHookSpec = { ...enabledHookSpec, enabled: false }
    expect(shouldRouteUpsertUserHookNative(disabledHookSpec)).toBe(false)
    const savedDisabledHook = await act(async () =>
      useAppStore.getState().upsertUserHook(disabledHookSpec),
    )
    expect(savedDisabledHook?.enabled).toBe(false)
    expect(cmdSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        op: 'upsert_user_hook',
        spec: expect.objectContaining({ enabled: false }),
      }),
    )
    expect(beginSpy).toHaveBeenCalledTimes(4)
    expect(endSpy).toHaveBeenCalledTimes(4)

    // 3) update_group_task -> normal update stays on command; force-close routes via nativeCommand + paired prompts
    const group = useAppStore.getState().groups[0]!
    const task = await act(async () =>
      useAppStore.getState().createGroupTask({
        groupId: group.group_id,
        title: 'Sync native force-close check',
        status: 'in_progress',
      }),
    )
    expect(task).not.toBeNull()

    const normalUpdated = await act(async () =>
      useAppStore.getState().updateGroupTask({
        taskId: task!.task_id,
        expectedRev: task!.rev,
        status: 'waiting',
      }),
    )
    expect(normalUpdated?.status).toBe('waiting')
    expect(shouldRouteUpdateGroupTaskNative({ force_reason: null })).toBe(false)
    expect(beginSpy).toHaveBeenCalledTimes(4)
    expect(endSpy).toHaveBeenCalledTimes(4)

    demo.p1b.setTaskCloseBlockers(task!.task_id, [{ kind: 'active_child_turns', count: 1 }])
    nativeSpy.mockRejectedValueOnce({
      code: 'user_cancelled',
      message: 'User cancelled force-close confirmation',
      retryable: false,
      recovery_action: { kind: 'none' },
    })
    const cancelledForce = await act(async () =>
      useAppStore.getState().forceCloseGroupTask({
        taskId: task!.task_id,
        expectedRev: normalUpdated!.rev,
        targetStatus: 'done',
        forceReason: 'Human override cancelled',
      }),
    )
    expect(cancelledForce).toBeNull()
    expect(beginSpy).toHaveBeenCalledTimes(5)
    expect(endSpy).toHaveBeenCalledTimes(5)
    expect(useAppStore.getState().groupTaskForceCloseBusy).toBe(false)

    expect(shouldRouteUpdateGroupTaskNative({ force_reason: 'Human verified' })).toBe(true)
    const forceClosed = await act(async () =>
      useAppStore.getState().forceCloseGroupTask({
        taskId: task!.task_id,
        expectedRev: normalUpdated!.rev,
        targetStatus: 'done',
        forceReason: 'Human verified all child work settled',
      }),
    )
    expect(forceClosed?.status).toBe('done')
    expect(beginSpy).toHaveBeenCalledTimes(6)
    expect(endSpy).toHaveBeenCalledTimes(6)

    // Forged receipt rejection on DemoTransport for all 3 ops
    await expect(
      demo.nativeCommand({
        op: 'approve_workspace_hook_config',
        workspace_scope_id: hookApproval.workspace_scope_id,
        rel_path: hookApproval.rel_path,
        expected_sha256: hookApproval.sha256,
        host_approval_receipt_id: 'forged-receipt',
      }),
    ).rejects.toThrow(/forged host receipt/i)
    await expect(
      demo.nativeCommand({
        op: 'upsert_user_hook',
        spec: enabledHookSpec,
        host_approval_receipt_id: 'forged-receipt',
      }),
    ).rejects.toThrow(/forged host receipt/i)
    await expect(
      demo.command({
        op: 'update_group_task',
        task_id: task!.task_id,
        expected_rev: forceClosed!.rev,
        status: 'cancelled',
        force_reason: 'Cannot bypass native channel',
      }),
    ).rejects.toThrow(/hex_native_command/i)
  })
})
