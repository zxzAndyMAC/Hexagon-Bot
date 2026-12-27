// ADE-CORE-P2 Wave P2-C Test Suite:
// - SecretProvidersSection URI-only validation (keychain://, op://, env://) & zero plaintext secrets
// - AccountProfilesSection health states + Epoch-sticky indicator + AccountSwitchCostModal confirm/cancel
// - DraftConflictMergeBar lossless 3-choice merge (Keep local / Use latest / Concatenate both)
// - session_draft_updated stream handling + disposeTransport clean resets
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { DemoTransport } from '@/transport/demoTransport'
import { useAppStore } from '@/store'
import { TooltipProvider } from '@/components/ui/tooltip'
import { SecretProvidersSection } from '@/components/settings/SecretProvidersSection'
import { AccountProfilesSection } from '@/components/settings/AccountProfilesSection'
import { AccountSwitchCostModal } from '@/components/chat/AccountSwitchCostModal'
import { DraftConflictMergeBar } from '@/components/chat/DraftConflictMergeBar'
import { validateSecretRefUri } from '@/stores/accountsSecretsSlice'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null

async function renderNode(node: React.ReactNode): Promise<HTMLElement> {
  if (!host) {
    host = document.createElement('div')
    document.body.appendChild(host)
    root = createRoot(host)
  }
  await act(async () => {
    root!.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return host
}

function setNativeInputValue(input: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
  setter?.call(input, value)
  input.dispatchEvent(new Event('input', { bubbles: true }))
}

beforeEach(async () => {
  localStorage.clear()
  await i18n.changeLanguage('en')
})

afterEach(async () => {
  vi.restoreAllMocks()
  if (root) {
    await act(async () => {
      root!.unmount()
    })
    root = null
  }
  host?.remove()
  host = null
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
})

describe('P2-C: External Secret Providers, Multi-Account Hot Switch & Draft Conflict Merge', () => {
  it('SecretProvidersSection validates URI-only references and rejects plaintext keys inline', async () => {
    expect(validateSecretRefUri('sk-ant-api03-plaintext-secret').ok).toBe(false)
    expect(validateSecretRefUri('env://AWS_SECRET_ACCESS_KEY').ok).toBe(false)
    expect(validateSecretRefUri('keychain://0194f000-0000-7000-8000-000000000009').ok).toBe(true)
    expect(validateSecretRefUri('op://Engineering/OpenAI/key').ok).toBe(true)
    expect(validateSecretRefUri('env://ANTHROPIC_API_KEY').ok).toBe(true)

    const demo = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
    })

    const el = await renderNode(<SecretProvidersSection />)
    expect(el.querySelector('[data-secret-provider="keychain"]')).not.toBeNull()
    expect(el.querySelector('[data-secret-provider="one_password_cli"]')).not.toBeNull()
    expect(el.querySelector('[data-secret-provider="env_allowlist"]')).not.toBeNull()

    const uriInput = el.querySelector<HTMLInputElement>('[data-secret-uri-input]')!
    await act(async () => {
      setNativeInputValue(uriInput, 'sk-live-secret-never-store')
    })
    expect(el.querySelector('[data-secret-uri-error="plaintext_rejected"]')).not.toBeNull()

    await act(async () => {
      setNativeInputValue(uriInput, 'op://Vault/Anthropic/api-key')
    })
    expect(el.querySelector('[data-secret-uri-valid="one_password_cli"]')).not.toBeNull()
  })

  it('AccountProfilesSection renders health states + Epoch-sticky badge and AccountSwitchCostModal supports cancel & confirm', async () => {
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
    })
    const sid = useAppStore.getState().activeSessionId!

    // Attempting to upsert plaintext secret directly fails closed before RPC
    const rejected = await act(async () => {
      return await useAppStore.getState().upsertAccountProfile({
        account_id: 'acct-bad',
        provider: 'openai',
        display_label: 'Bad Plaintext',
        secret_ref: { provider: 'env_allowlist', uri: 'sk-plaintext-1234', redacted_label: '' },
      })
    })
    expect(rejected).toBeNull()

    const el = await renderNode(
      <div>
        <AccountProfilesSection sessionId={sid} botId="bot-architect" />
        <AccountSwitchCostModal />
      </div>,
    )

    expect(el.querySelector('[data-epoch-sticky-badge]')).not.toBeNull()
    const sectionManualNotice = el.querySelector<HTMLElement>('[data-account-manual-only-notice]')!
    expect(sectionManualNotice).not.toBeNull()
    expect(sectionManualNotice.textContent).toMatch(/manual switching only/i)
    expect(sectionManualNotice.textContent).toContain('HTTP 429')
    expect(
      sectionManualNotice.querySelectorAll('button, input, [role="radio"], [role="switch"]'),
    ).toHaveLength(0)
    expect(el.querySelector('[data-account-card="acct-anthropic-primary"]')?.getAttribute('data-account-health')).toBe('healthy')
    expect(el.querySelector('[data-account-card="acct-anthropic-backup"]')?.getAttribute('data-account-health')).toBe('soft_warn')

    // Click "Switch account..." to open cost preview modal
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-account-switch-btn="acct-anthropic-backup"]')!.click()
    })
    const switchModal = document.querySelector<HTMLElement>('[data-slot="account-switch-cost-modal"]')!
    expect(switchModal).not.toBeNull()
    const modalManualNotice = switchModal.querySelector<HTMLElement>('[data-account-manual-only-notice]')!
    expect(modalManualNotice).not.toBeNull()
    expect(modalManualNotice.textContent).toMatch(/manual switching only/i)
    expect(modalManualNotice.textContent).toContain('HTTP 429')
    expect(
      modalManualNotice.querySelectorAll('button, input, [role="radio"], [role="switch"]'),
    ).toHaveLength(0)
    expect(document.querySelector('[data-switch-rebuild-tokens]')?.textContent).toContain('48,200 tok')
    expect(document.querySelector('[data-switch-est-cost]')?.textContent).toContain('$0.1446')

    // Cancel closes modal without switching
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-switch-cancel-btn]')!.click()
    })
    expect(useAppStore.getState().accountSwitchModalOpen).toBe(false)
    expect(useAppStore.getState().activeAccountIdBySession[sid]).toBeUndefined()

    // Open again and Confirm switch
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-account-switch-btn="acct-anthropic-backup"]')!.click()
    })
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-switch-confirm-btn]')!.click()
    })
    expect(useAppStore.getState().accountSwitchModalOpen).toBe(false)
    expect(useAppStore.getState().activeAccountIdBySession[sid]).toBe('acct-anthropic-backup')

    // Verify zh-CN localization of manual-only HTTP 429 disclosure
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    const zhEl = await renderNode(
      <div>
        <AccountProfilesSection sessionId={sid} botId="bot-architect" />
      </div>,
    )
    const zhNotice = zhEl.querySelector<HTMLElement>('[data-account-manual-only-notice]')!
    expect(zhNotice.textContent).toContain('仅支持手动切换')
    expect(zhNotice.textContent).toContain('HTTP 429')
  })

  it('DraftConflictMergeBar supports Keep local, Use latest, and Concatenate both without dropping text', async () => {
    const demo = new DemoTransport({ streamDelayMs: 0 })
    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
    })
    const sid = useAppStore.getState().activeSessionId!

    // Choice 1: Keep local
    await act(async () => {
      useAppStore.setState((s) => ({
        draftsBySession: { ...s.draftsBySession, [sid]: 'My local paragraph' },
        draftConflictBySession: {
          ...s.draftConflictBySession,
          [sid]: {
            session_id: sid,
            server_revision: 4,
            server_text: 'Remote window text',
            server_stashed_text: null,
            server_writer_window_id: '0194f000-0000-7000-8000-ffffffffffff',
            server_updated_at_ms: Date.now(),
          },
        },
      }))
    })
    const el = await renderNode(<DraftConflictMergeBar sessionId={sid} />)
    expect(el.querySelector('[data-slot="draft-conflict-merge-bar"]')).not.toBeNull()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-draft-conflict-keep-local]')!.click()
    })
    expect(useAppStore.getState().draftsBySession[sid]).toBe('My local paragraph')
    expect(useAppStore.getState().draftConflictBySession[sid]).toBeNull()

    // Choice 2: Use latest
    await act(async () => {
      useAppStore.setState((s) => ({
        draftsBySession: { ...s.draftsBySession, [sid]: 'Local outdated' },
        draftConflictBySession: {
          ...s.draftConflictBySession,
          [sid]: {
            session_id: sid,
            server_revision: 5,
            server_text: 'Latest server text',
            server_stashed_text: null,
            server_writer_window_id: '0194f000-0000-7000-8000-ffffffffffff',
            server_updated_at_ms: Date.now(),
          },
        },
      }))
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-draft-conflict-use-latest]')!.click()
    })
    expect(useAppStore.getState().draftsBySession[sid]).toBe('Latest server text')
    expect(useAppStore.getState().draftRevisionBySession[sid]).toBe(5)

    // Choice 3: Concatenate both
    await act(async () => {
      useAppStore.setState((s) => ({
        draftsBySession: { ...s.draftsBySession, [sid]: 'Second half from local' },
        draftConflictBySession: {
          ...s.draftConflictBySession,
          [sid]: {
            session_id: sid,
            server_revision: 6,
            server_text: 'First half from remote',
            server_stashed_text: null,
            server_writer_window_id: '0194f000-0000-7000-8000-ffffffffffff',
            server_updated_at_ms: Date.now(),
          },
        },
      }))
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-draft-conflict-concat-both]')!.click()
    })
    expect(useAppStore.getState().draftsBySession[sid]).toBe('First half from remote\n\nSecond half from local')

    // disposeTransport cleans up P2-C slices cleanly
    await act(async () => {
      await useAppStore.getState().disposeTransport()
    })
    expect(useAppStore.getState().accountProfiles).toEqual([])
    expect(useAppStore.getState().secretProviders).toEqual([])
    expect(useAppStore.getState().draftConflictBySession).toEqual({})
  })
})
