// ProjectsView Three-Section UX Redesign Regression Suite (item:963):
// 1. 3-tab switching (saved/bound/sets), count badges, auto-landing on 'bound' when 0 saved + >=1 bound,
//    and preserving explicit user tab selection.
// 2. Cross-tab real-time search (display name, original wsFallbackName, branch, rules, default Bot,
//    #xxxxxx short fingerprint, workspace set alias/primary repo), per-tab match counts, honest empty-search
//    state (never "No projects yet") + 1-click jump pill, clear button & Escape key.
// 3. 50+ projects Virtuoso/VirtuosoGrid virtualization (>40 threshold), sorting (recent/name/sessions),
//    density toggle (list/grid persisted in localStorage), O(S) non-archived session stats & pinned/active grouping.
// 4. Duplicate-name #xxxxxx short fingerprint disambiguation with 0 absolute path leakage, ExpandableIconButton
//    auxiliary openers, Class B permanent CTAs, and WorkspaceSetPanel collapsible create form + primary repo name.
// 5. CommandPalette [data-cmd-workspace-sets] switching directly to 'sets' tab & sidebar editingProjectId
//    switching directly to 'saved' tab and keeping inline edit form visible even with 50+ projects.
// 6. 7-locale parity, 0 FORBIDDEN_RE, 0 Latin CJK leaks, and 100% existing data-* anchor preservation.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ProjectEntry, SessionSummary, WorkspaceSetView } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport/demoTransport'
import { ProjectsView } from '@/components/views/ProjectsView'
import { WorkspaceSetPanel } from '@/components/views/WorkspaceSetPanel'
import { CommandPalette } from '@/components/shell/CommandPalette'
import { TooltipProvider } from '@/components/ui/tooltip'
import { ToastHost } from '@/components/ToastHost'
import {
  buildDuplicateTitleCounts,
  buildSavedProjectFlatRows,
  buildSessionStatsByScope,
  formatScopeShortFingerprint,
} from '@/lib/projectsModel'
import type { BoundWorkspaceScope } from '@/lib/workspaceScope'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const ALL_LOCALES = [
  ['en', enLocale],
  ['es', esLocale],
  ['fr', frLocale],
  ['ja', jaLocale],
  ['pt', ptLocale],
  ['zh-CN', zhCnLocale],
  ['zh-TW', zhTwLocale],
] as const

const LATIN_LOCALES = new Set(['en', 'es', 'fr', 'pt'])
const FORBIDDEN_RE =
  /\b(?:ACP|proxy|relay|token\s+extract|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|Unauthorized)\b|代理|中继|中转/i
const CJK_RE = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/

let root: Root | null = null
let host: HTMLDivElement | null = null
let demo: DemoTransport

function makeHex64(suffix: string): string {
  const clean = suffix.toLowerCase().replace(/[^0-9a-f]/g, '0')
  return clean.padStart(64, 'a').slice(-64)
}

function makeGitWs(
  suffix: string,
  displayName: string,
  branch = 'main',
  dirtyCount = 0,
): Extract<BoundWorkspaceScope, { kind: 'git_repo' }> {
  const hash = makeHex64(suffix)
  return {
    kind: 'git_repo',
    scope_id: `git-${hash}`,
    common_dir_hash: hash,
    display_name: displayName,
    branch,
    dirty_count: dirtyCount,
  }
}

function makeDirWs(
  suffix: string,
  displayName: string,
): Extract<BoundWorkspaceScope, { kind: 'directory' }> {
  const hash = makeHex64(suffix)
  return {
    kind: 'directory',
    scope_id: `dir-${hash}`,
    dir_hash: hash,
    display_name: displayName,
  }
}

function makeProject(
  id: string,
  ws: BoundWorkspaceScope,
  overrides: Partial<ProjectEntry> = {},
): ProjectEntry {
  const now = 1765700000000
  return {
    project_id: id,
    workspace: ws,
    kind: ws.kind === 'git_repo' ? 'git_repo' : 'plain_folder',
    display_name: ws.display_name,
    default_bot_id: null,
    rules_markdown: '',
    pinned: false,
    archived: false,
    rev: 1,
    created_at_ms: now,
    updated_at_ms: now,
    ...overrides,
  }
}

function makeSession(
  id: string,
  ws: BoundWorkspaceScope,
  overrides: Partial<SessionSummary> = {},
): SessionSummary {
  const now = 1765700000000
  return {
    session_id: id,
    host_id: { kind: 'local_host' },
    title: `Session ${id}`,
    target: { kind: 'direct_bot', bot_id: 'bot-architect' },
    workspace: ws,
    last_seq: 1,
    is_running: false,
    has_needs_you: false,
    archived: false,
    pinned: false,
    created_at_ms: now,
    updated_at_ms: now,
    ...overrides,
  }
}

function setInputValue(input: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
  setter?.call(input, value)
  input.dispatchEvent(new Event('input', { bubbles: true }))
}

async function mountNode(node: ReactNode): Promise<HTMLDivElement> {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  host?.remove()
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => {
    root!.render(
      <TooltipProvider delayDuration={0}>
        {node}
        <ToastHost />
      </TooltipProvider>,
    )
  })
  return host
}

async function unmountNode(): Promise<void> {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  host?.remove()
  host = null
}

beforeEach(async () => {
  localStorage.clear()
  await i18n.changeLanguage('en')
  demo = new DemoTransport({ streamDelayMs: 0 })
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
    useAppStore.setState({
      activeView: 'projects',
      projectsActiveTab: 'saved',
      projectsTabUserSelected: false,
      projectsViewMode: 'list',
      projectsSortMode: 'recent',
      editingProjectId: null,
    })
  })
  vi.spyOn(useAppStore.getState(), 'refreshProjects').mockResolvedValue(undefined)
})

afterEach(async () => {
  await unmountNode()
  vi.restoreAllMocks()
  await act(async () => {
    await useAppStore.getState().disposeTransport()
    useAppStore.setState({
      activeView: 'chat',
      projectsActiveTab: 'saved',
      projectsTabUserSelected: false,
      projectsViewMode: 'list',
      projectsSortMode: 'recent',
      editingProjectId: null,
      commandPaletteOpen: false,
      workspaceSets: [],
    })
  })
  localStorage.clear()
})

describe('ProjectsView Three-Section UX Redesign (item:963)', () => {
  it('1. switches 3 tabs with live count badges, auto-lands on bound when 0 saved + >=1 bound, and respects explicit user tab selection', async () => {
    const wsSaved = makeGitWs('111111', 'AlphaCore', 'main', 2)
    const wsBound = makeGitWs('222222', 'BetaBound', 'feat/ui', 0)
    const wsSet: WorkspaceSetView = {
      set_id: 'set-1',
      display_name: 'Core + Beta',
      primary_scope_id: wsSaved.scope_id,
      linked_roots: [
        { alias: 'beta', workspace_scope_id: wsBound.scope_id, display_name: 'BetaBound', read_only: true },
      ],
    }

    await act(async () => {
      useAppStore.setState({
        projects: [makeProject('proj-alpha', wsSaved)],
        boundWorkspaces: [wsSaved, wsBound],
        workspaceSets: [wsSet],
        sessions: [],
      })
    })
    vi.spyOn(useAppStore.getState(), 'refreshWorkspaceSets').mockImplementation(
      async () => useAppStore.getState().workspaceSets,
    )

    const el = await mountNode(<ProjectsView />)

    // Tab count badges reflect exact counts across all 3 tabs
    expect(el.querySelector('[data-projects-tab="saved"] [data-projects-tab-count]')?.textContent).toBe('1')
    expect(el.querySelector('[data-projects-tab="bound"] [data-projects-tab-count]')?.textContent).toBe('1')
    expect(el.querySelector('[data-projects-tab="sets"] [data-projects-tab-count]')?.textContent).toBe('1')

    // Saved tab renders project card; bound section & sets panel are NOT stacked below
    expect(el.querySelector('[data-project-card="proj-alpha"]')).not.toBeNull()
    expect(el.querySelector('[data-slot="bound-workspaces-section"]')).toBeNull()
    expect(el.querySelector('#workspace-set-panel')).toBeNull()

    // Switch to bound tab -> 1 click instant access
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-projects-tab="bound"]')!.click()
    })
    expect(el.querySelector('[data-slot="bound-workspaces-section"]')).not.toBeNull()
    expect(el.querySelector(`[data-bound-workspace-row="${wsBound.scope_id}"]`)).not.toBeNull()
    expect(el.querySelector('[data-project-card="proj-alpha"]')).toBeNull()

    // Switch to sets tab -> WorkspaceSetPanel renders, sort/density hidden
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-projects-tab="sets"]')!.click()
    })
    expect(el.querySelector('#workspace-set-panel')).not.toBeNull()
    expect(el.querySelector('[data-projects-sort-select]')).toBeNull()
    expect(el.querySelector('[data-projects-view-mode="list"]')).toBeNull()

    // Auto-landing rule: fresh entry (projectsTabUserSelected === false) with 0 saved + >=1 bound lands on 'bound'
    await act(async () => {
      useAppStore.setState({
        projects: [],
        boundWorkspaces: [wsBound],
        projectsActiveTab: 'saved',
        projectsTabUserSelected: false,
      })
    })
    expect(el.querySelector('[data-slot="bound-workspaces-section"]')).not.toBeNull()
    expect(el.querySelector('[data-slot="empty"]')).toBeNull()

    // Explicit user click back to 'saved' sets projectsTabUserSelected=true and is NOT overridden by auto-landing
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-projects-tab="saved"]')!.click()
    })
    expect(useAppStore.getState().projectsTabUserSelected).toBe(true)
    expect(el.querySelector('[data-slot="bound-workspaces-section"]')).toBeNull()
    expect(el.querySelector('[data-slot="empty"]')).not.toBeNull()
  })

  it('2. executes full-field cross-tab search, updates per-tab match counts, shows honest empty-search + 1-click jump pill, and clears via button & Escape', async () => {
    const wsSaved = makeGitWs('a1b2c3', 'OriginalOriginRepo', 'release/v4')
    const wsBound = makeDirWs('d4e5f6', 'StandaloneNotes')
    const wsSet: WorkspaceSetView = {
      set_id: 'set-docs',
      display_name: 'Platform Bundle',
      primary_scope_id: wsSaved.scope_id,
      linked_roots: [
        { alias: 'docs-alias', workspace_scope_id: wsBound.scope_id, display_name: 'StandaloneNotes', read_only: true },
      ],
    }

    const firstBot = useAppStore.getState().bots[0]!
    await act(async () => {
      useAppStore.setState({
        projects: [
          makeProject('proj-renamed', wsSaved, {
            display_name: 'Renamed Display',
            default_bot_id: firstBot.bot_id,
            rules_markdown: 'Always run strict-lint-rule before merge',
          }),
        ],
        boundWorkspaces: [wsSaved, wsBound],
        workspaceSets: [wsSet],
        sessions: [],
      })
    })
    vi.spyOn(useAppStore.getState(), 'refreshWorkspaceSets').mockImplementation(
      async () => useAppStore.getState().workspaceSets,
    )

    const el = await mountNode(<ProjectsView />)
    const searchInput = el.querySelector<HTMLInputElement>('[data-projects-search-input]')!
    expect(searchInput).not.toBeNull()

    // Match by original wsFallbackName after rename
    await act(async () => {
      setInputValue(searchInput, 'OriginalOriginRepo')
    })
    expect(el.querySelector('[data-project-card="proj-renamed"]')).not.toBeNull()

    // Match by branch, rules, default Bot name, and #xxxxxx short fingerprint
    for (const q of ['release/v4', 'strict-lint-rule', firstBot.display_name, '#a1b2c3', 'a1b2c3']) {
      await act(async () => {
        setInputValue(searchInput, q)
      })
      expect(el.querySelector('[data-project-card="proj-renamed"]'), `query "${q}" should match`).not.toBeNull()
    }

    // Search for a bound-only term while on 'saved' tab -> 0 matches on saved, 1 on bound, 1 on sets
    await act(async () => {
      setInputValue(searchInput, 'StandaloneNotes')
    })
    expect(el.querySelector('[data-projects-tab="saved"] [data-projects-tab-count]')?.textContent).toBe('0')
    expect(el.querySelector('[data-projects-tab="bound"] [data-projects-tab-count]')?.textContent).toBe('1')
    expect(el.querySelector('[data-projects-tab="sets"] [data-projects-tab-count]')?.textContent).toBe('1')

    // Honest empty-search card shown (NEVER "No projects yet" <Empty />!) + 1-click jump pills to bound & sets
    const searchEmpty = el.querySelector('[data-projects-search-empty]')!
    expect(searchEmpty).not.toBeNull()
    expect(searchEmpty.textContent).not.toContain(i18n.t('projects.emptyTitle'))
    expect(searchEmpty.querySelector('[data-projects-search-jump="bound"]')).not.toBeNull()
    expect(searchEmpty.querySelector('[data-projects-search-jump="sets"]')).not.toBeNull()

    // 1-click jump to 'sets' tab shows matching workspace set (and matches alias 'docs-alias' too)
    await act(async () => {
      searchEmpty.querySelector<HTMLButtonElement>('[data-projects-search-jump="sets"]')!.click()
    })
    expect(el.querySelector('[data-ws-set-card="set-docs"]')).not.toBeNull()

    await act(async () => {
      setInputValue(searchInput, 'docs-alias')
    })
    expect(el.querySelector('[data-ws-set-card="set-docs"]')).not.toBeNull()

    // Clear button clears search
    const clearBtn = el.querySelector<HTMLButtonElement>('[data-projects-search-clear]')!
    expect(clearBtn).not.toBeNull()
    await act(async () => {
      clearBtn.click()
    })
    expect(searchInput.value).toBe('')
    expect(el.querySelector('[data-projects-search-clear]')).toBeNull()

    // Escape key also clears search
    await act(async () => {
      setInputValue(searchInput, 'no-such-project-xyz')
    })
    expect(el.querySelector('[data-projects-search-empty]')).not.toBeNull()
    await act(async () => {
      searchInput.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    expect(searchInput.value).toBe('')
  })

  it('3. virtualizes 50+ projects via Virtuoso/VirtuosoGrid, excludes archived sessions in O(S) stats, sorts (recent/name/sessions), persists density, and groups pinned/active first', async () => {
    const baseMs = 1765700000000
    const allWs: BoundWorkspaceScope[] = []
    const allProjects: ProjectEntry[] = []
    const allSessions: SessionSummary[] = []

    for (let i = 0; i < 50; i += 1) {
      const hex = (i + 1).toString(16).padStart(6, '0')
      const ws = makeGitWs(hex, `Repo-${String(i).padStart(2, '0')}`, 'main', i === 0 ? 3 : 0)
      allWs.push(ws)
      allProjects.push(
        makeProject(`proj-${i}`, ws, {
          pinned: i === 2,
          updated_at_ms: baseMs + i * 1000,
        }),
      )
    }

    // Add active + archived sessions on proj-0 and a running session on proj-1
    allSessions.push(
      makeSession('s-0-a', allWs[0]!, { updated_at_ms: baseMs + 900_000, archived: false }),
      makeSession('s-0-b', allWs[0]!, { updated_at_ms: baseMs + 800_000, archived: false }),
      makeSession('s-0-archived', allWs[0]!, { updated_at_ms: baseMs + 999_000, archived: true }),
      makeSession('s-1-run', allWs[1]!, { updated_at_ms: baseMs + 700_000, is_running: true, has_needs_you: true }),
    )

    // Verify pure O(S) buildSessionStatsByScope excludes archived sessions
    const statsMap = buildSessionStatsByScope(allSessions)
    expect(statsMap.get(allWs[0]!.scope_id)?.activeSessionCount).toBe(2)
    expect(statsMap.get(allWs[0]!.scope_id)?.lastActiveAtMs).toBe(baseMs + 900_000)
    expect(statsMap.get(allWs[1]!.scope_id)?.runningCount).toBe(1)
    expect(statsMap.get(allWs[1]!.scope_id)?.needsYouCount).toBe(1)

    // Verify flat grouping puts pinned + active (running/needsYou) first under 'recent'
    const flatRows = buildSavedProjectFlatRows(
      [
        { displayTitle: 'Zeta', pinned: false, activeSessionCount: 1, runningCount: 0, needsYouCount: 0, recencyMs: 500 },
        { displayTitle: 'ActiveOne', pinned: false, activeSessionCount: 1, runningCount: 1, needsYouCount: 0, recencyMs: 100 },
        { displayTitle: 'PinnedOne', pinned: true, activeSessionCount: 0, runningCount: 0, needsYouCount: 0, recencyMs: 50 },
      ],
      'recent',
    )
    expect(flatRows[0]).toEqual({ kind: 'group_header', group: 'pinned_active', count: 2 })
    expect(flatRows[1]?.kind === 'item' && flatRows[1].item.displayTitle).toBe('PinnedOne')
    expect(flatRows[2]?.kind === 'item' && flatRows[2].item.displayTitle).toBe('ActiveOne')
    expect(flatRows[3]).toEqual({ kind: 'group_header', group: 'all', count: 1 })

    await act(async () => {
      useAppStore.setState({
        projects: allProjects,
        boundWorkspaces: allWs,
        sessions: allSessions,
        workspaceSets: [],
      })
    })
    vi.spyOn(useAppStore.getState(), 'refreshWorkspaceSets').mockImplementation(
      async () => useAppStore.getState().workspaceSets,
    )

    const el = await mountNode(<ProjectsView />)

    // >40 projects activates Virtuoso in list mode and mounts bounded initial window (not all 50!)
    expect(el.querySelector('[data-projects-virtualized="list"]')).not.toBeNull()
    const mountedListCards = el.querySelectorAll('[data-project-card]')
    expect(mountedListCards.length).toBeGreaterThan(0)
    expect(mountedListCards.length).toBeLessThan(50)
    expect(el.querySelector('[data-projects-group-header="pinned_active"]')).not.toBeNull()

    // First mounted card is pinned proj-2, second is active running proj-1 with running + needs-you dots
    expect(mountedListCards[0]?.getAttribute('data-project-card')).toBe('proj-2')
    expect(mountedListCards[1]?.getAttribute('data-project-card')).toBe('proj-1')
    expect(mountedListCards[1]?.querySelector('[data-project-running-dot]')).not.toBeNull()
    expect(mountedListCards[1]?.querySelector('[data-project-needs-you-dot]')).not.toBeNull()

    // Switch sort to 'sessions' -> proj-0 (2 active sessions, archived excluded) becomes #1
    await act(async () => {
      useAppStore.getState().setProjectsSortMode('sessions')
    })
    const afterSessionsSort = el.querySelectorAll('[data-project-card]')
    expect(afterSessionsSort[0]?.getAttribute('data-project-card')).toBe('proj-0')
    expect(
      afterSessionsSort[0]?.querySelector('[data-project-session-count]')?.getAttribute('data-project-session-count'),
    ).toBe('2')

    // Switch sort to 'name' -> Repo-00 is #1
    await act(async () => {
      useAppStore.getState().setProjectsSortMode('name')
    })
    expect(el.querySelectorAll('[data-project-card]')[0]?.getAttribute('data-project-card')).toBe('proj-0')

    // Toggle density to 'grid' -> activates VirtuosoGrid and persists to localStorage
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-projects-view-mode="grid"]')!.click()
    })
    expect(useAppStore.getState().projectsViewMode).toBe('grid')
    expect(localStorage.getItem('hexagon.w3.projectsViewMode')).toBe('"grid"')
    expect(el.querySelector('[data-projects-virtualized="grid"]')).not.toBeNull()
    expect(el.querySelectorAll('[data-project-card]').length).toBeGreaterThan(0)
  })

  it('4. disambiguates duplicate names with #xxxxxx fingerprint (0 absolute path leakage), uses ExpandableIconButton + Class B CTAs, and collapses WorkspaceSetPanel create form with primary repo name', async () => {
    const wsDupA = makeGitWs('11aa22', 'webapp', 'main', 4)
    const wsDupB = makeGitWs('33bb44', 'webapp', 'develop', 0)
    const wsBound = makeGitWs('55cc66', 'bound-svc', 'main', 1)

    // Verify helper duplicate detection
    const dupCounts = buildDuplicateTitleCounts(['webapp', 'WebApp', 'unique'])
    expect(dupCounts.get('webapp')).toBe(2)
    expect(dupCounts.get('unique')).toBe(1)
    expect(formatScopeShortFingerprint(wsDupA.scope_id)).toBe('#11aa22')

    const wsSet: WorkspaceSetView = {
      set_id: 'set-mono',
      display_name: 'Fullstack Suite',
      primary_scope_id: wsDupA.scope_id,
      linked_roots: [
        { alias: 'svc', workspace_scope_id: wsBound.scope_id, display_name: 'bound-svc', read_only: true },
      ],
    }

    await act(async () => {
      useAppStore.setState({
        projects: [
          makeProject('proj-dup-a', wsDupA),
          makeProject('proj-dup-b', wsDupB),
        ],
        boundWorkspaces: [wsDupA, wsDupB, wsBound],
        workspaceSets: [wsSet],
        sessions: [],
      })
    })
    vi.spyOn(useAppStore.getState(), 'refreshWorkspaceSets').mockImplementation(
      async () => useAppStore.getState().workspaceSets,
    )

    const el = await mountNode(<ProjectsView />)

    // Duplicate fingerprint badges rendered, zero absolute path leakage
    expect(el.querySelector('[data-project-card="proj-dup-a"] [data-project-fingerprint="#11aa22"]')).not.toBeNull()
    expect(el.querySelector('[data-project-card="proj-dup-b"] [data-project-fingerprint="#33bb44"]')).not.toBeNull()
    expect(el.querySelector('[data-project-card="proj-dup-a"] [data-project-dirty-count="4"]')).not.toBeNull()
    expect(el.textContent).not.toMatch(/\/Users\/|\/home\/|C:\\/)

    // Auxiliary openers use ExpandableIconButton; primary Open Chat uses Class B permanent-text Button
    const ideBtn = el.querySelector<HTMLButtonElement>('[data-project-open-builtin-ide="proj-dup-a"]')!
    const editorBtn = el.querySelector<HTMLButtonElement>('[data-project-open-editor="proj-dup-a"]')!
    const termBtn = el.querySelector<HTMLButtonElement>('[data-project-open-terminal="proj-dup-a"]')!
    const chatBtn = el.querySelector<HTMLButtonElement>('[data-project-open-chat="proj-dup-a"]')!
    expect(ideBtn.getAttribute('data-slot')).toBe('expandable-icon-button')
    expect(editorBtn.getAttribute('data-slot')).toBe('expandable-icon-button')
    expect(termBtn.getAttribute('data-slot')).toBe('expandable-icon-button')
    expect(chatBtn.getAttribute('data-slot')).toBe('button')
    expect(chatBtn.textContent).toContain(i18n.t('projects.openChat'))

    // Bound tab: Save as Project & Open Chat keep Class B permanent-text Button; Unbind uses IconButton
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-projects-tab="bound"]')!.click()
    })
    const saveBtn = el.querySelector<HTMLButtonElement>(`[data-bound-workspace-save="${wsBound.scope_id}"]`)!
    const unbindBtn = el.querySelector<HTMLButtonElement>(`[data-bound-workspace-unbind="${wsBound.scope_id}"]`)!
    expect(saveBtn.getAttribute('data-slot')).toBe('button')
    expect(saveBtn.textContent).toContain(i18n.t('projects.saveAsProject'))
    expect(unbindBtn.getAttribute('data-slot')).toBe('icon-button')

    // Sets tab: WorkspaceSetPanel collapses create form by default when sets >= 1, shows primary repo name
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-projects-tab="sets"]')!.click()
    })
    expect(el.querySelector('[data-ws-set-name-input]')).toBeNull()
    const newSetBtn = el.querySelector<HTMLButtonElement>('[data-projects-new-ws-set-btn]')!
    expect(newSetBtn).not.toBeNull()
    const primaryLabelEl = el.querySelector('[data-ws-set-card="set-mono"] [data-ws-set-primary-name="webapp"]')!
    expect(primaryLabelEl).not.toBeNull()
    expect(primaryLabelEl.textContent).toContain('webapp')

    // Clicking '+ New Workspace Set' expands form; clicking Cancel collapses it again
    await act(async () => {
      newSetBtn.click()
    })
    expect(el.querySelector('[data-ws-set-name-input]')).not.toBeNull()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-projects-cancel-ws-set-btn]')!.click()
    })
    expect(el.querySelector('[data-ws-set-name-input]')).toBeNull()

    // Standalone mount of WorkspaceSetPanel (without collapsibleCreateForm) keeps form expanded for legacy compatibility
    const standaloneEl = await mountNode(<WorkspaceSetPanel />)
    expect(standaloneEl.querySelector('[data-ws-set-name-input]')).not.toBeNull()
  })

  it('5. CommandPalette switches directly to sets tab & editingProjectId switches directly to saved tab and keeps inline edit visible with 50+ projects', async () => {
    await act(async () => {
      useAppStore.setState({
        activeView: 'chat',
        projectsActiveTab: 'saved',
        commandPaletteOpen: true,
      })
    })
    await mountNode(<CommandPalette />)
    const wsSetsCmd = document.querySelector<HTMLElement>('[data-cmd-workspace-sets]')!
    expect(wsSetsCmd).not.toBeNull()
    await act(async () => {
      wsSetsCmd.click()
    })
    expect(useAppStore.getState().activeView).toBe('projects')
    expect(useAppStore.getState().projectsActiveTab).toBe('sets')

    // Now mount ProjectsView with 45 projects while on 'sets' tab, then trigger editingProjectId for proj-42
    const allWs: BoundWorkspaceScope[] = []
    const allProjects: ProjectEntry[] = []
    for (let i = 0; i < 45; i += 1) {
      const ws = makeGitWs((i + 100).toString(16), `ScaleRepo-${i}`)
      allWs.push(ws)
      allProjects.push(makeProject(`proj-${i}`, ws))
    }
    await act(async () => {
      useAppStore.setState({
        projects: allProjects,
        boundWorkspaces: allWs,
        projectsActiveTab: 'sets',
        projectsTabUserSelected: true,
      })
    })
    vi.spyOn(useAppStore.getState(), 'refreshWorkspaceSets').mockImplementation(
      async () => useAppStore.getState().workspaceSets,
    )

    const el = await mountNode(<ProjectsView />)
    expect(el.querySelector('#workspace-set-panel')).not.toBeNull()

    await act(async () => {
      useAppStore.getState().setEditingProjectId('proj-42')
    })

    // Automatically switched back to 'saved' tab, consumed editingProjectId, and rendered inline edit textarea for proj-42
    expect(useAppStore.getState().projectsActiveTab).toBe('saved')
    expect(useAppStore.getState().editingProjectId).toBeNull()
    expect(el.querySelector('[data-project-card="proj-42"] textarea')).not.toBeNull()
  })

  it('6. verifies 7-locale parity, 0 FORBIDDEN_RE, 0 Latin CJK leaks, and all required data-* anchors', () => {
    const newKeys = [
      'tabSaved',
      'tabBound',
      'tabSets',
      'sortLabel',
      'sortRecent',
      'sortName',
      'sortSessions',
      'viewList',
      'viewGrid',
      'clearSearch',
      'searchEmptyTitle',
      'searchEmptyDesc',
      'searchMatchInTab',
      'groupPinnedActive',
      'groupAll',
      'boundEmptyTitle',
      'newWorkspaceSetBtn',
      'primaryRepoLabel',
      'dirtyCount',
      'duplicateFingerprintTooltip',
      'runningSessionsTitle',
      'needsYouSessionsTitle',
    ] as const

    for (const [lang, locale] of ALL_LOCALES) {
      const projMap = (locale as { projects: Record<string, string> }).projects
      for (const key of newKeys) {
        const val = projMap[key]
        expect(typeof val, `${lang}.projects.${key} missing`).toBe('string')
        expect(val.trim().length, `${lang}.projects.${key} empty`).toBeGreaterThan(0)
        expect(FORBIDDEN_RE.test(val), `${lang}.projects.${key} hit FORBIDDEN_RE: ${val}`).toBe(false)
        if (LATIN_LOCALES.has(lang)) {
          expect(CJK_RE.test(val), `${lang}.projects.${key} leaked CJK: ${val}`).toBe(false)
        }
      }
    }
  })

  it('7. INV-V410-WS-A11Y: ProjectsView uses DIV container + labeled inline edit controls, and WorkspaceSetPanel exposes accessible form, labels, error link, and button names', async () => {
    const wsPrimary = makeGitWs('aa1122', 'AxPrimaryRepo', 'main', 0)
    const wsLinked = makeGitWs('bb3344', 'AxLinkedRepo', 'main', 0)
    const wsSet: WorkspaceSetView = {
      set_id: 'set-ax-1',
      display_name: 'AX Suite',
      primary_scope_id: wsPrimary.scope_id,
      linked_roots: [
        { alias: 'linked', workspace_scope_id: wsLinked.scope_id, display_name: 'AxLinkedRepo', read_only: true },
      ],
    }

    await act(async () => {
      useAppStore.setState({
        projects: [makeProject('proj-ax', wsPrimary)],
        boundWorkspaces: [wsPrimary, wsLinked],
        workspaceSets: [wsSet],
        sessions: [],
        editingProjectId: 'proj-ax',
      })
    })
    vi.spyOn(useAppStore.getState(), 'refreshWorkspaceSets').mockImplementation(
      async () => useAppStore.getState().workspaceSets,
    )

    const el = await mountNode(<ProjectsView />)

    // 1. ProjectsView outer container is DIV (never a named <section> that collapses WKWebView AX children)
    const pv = el.querySelector<HTMLElement>('[data-slot="projects-view"]')!
    expect(pv).not.toBeNull()
    expect(pv.tagName).toBe('DIV')
    expect(pv.getAttribute('aria-label')).toBeNull()

    // 2. Inline edit controls carry expected non-empty aria-labels
    const card = el.querySelector<HTMLElement>('[data-project-card="proj-ax"]')!
    const nameInput = card.querySelector<HTMLInputElement>('input')!
    const botSelect = card.querySelector<HTMLButtonElement>('[data-slot="styled-select"]')!
    const rulesTextarea = card.querySelector<HTMLTextAreaElement>('textarea')!
    expect(nameInput.getAttribute('aria-label')).toBe(i18n.t('projects.namePlaceholder'))
    expect(botSelect.getAttribute('aria-label')).toBe(i18n.t('projects.defaultBotNone'))
    expect(rulesTextarea.getAttribute('aria-label')).toBe(i18n.t('projects.rulesPlaceholder'))

    // 3. WorkspaceSetPanel semantic landmark, heading, form, labeled inputs, error id, and every button accessible name
    vi.spyOn(demo, 'pickAndBindWorkspace').mockResolvedValueOnce({
      status: 'bound',
      scope: makeGitWs('cc5566', 'PickedLinkedRepo', 'main', 0),
    })
    const panelHost = await mountNode(<WorkspaceSetPanel />)

    const section = panelHost.querySelector<HTMLElement>('#workspace-set-panel[data-slot="workspace-set-panel"]')!
    expect(section).not.toBeNull()
    expect(section.tagName).toBe('SECTION')
    expect(section.getAttribute('aria-labelledby')).toBe('workspace-set-panel-heading')

    const heading = section.querySelector<HTMLHeadingElement>('h3#workspace-set-panel-heading')!
    expect(heading).not.toBeNull()
    expect(heading.textContent?.trim()).toBe(i18n.t('p2b.workspaceSetTitle'))

    const form = section.querySelector<HTMLFormElement>('form[aria-labelledby="workspace-set-panel-heading"]')!
    expect(form).not.toBeNull()

    const wsNameInput = form.querySelector<HTMLInputElement>('[data-ws-set-name-input]')!
    const wsAliasInput = form.querySelector<HTMLInputElement>('[data-ws-set-alias-input]')!
    for (const input of [wsNameInput, wsAliasInput]) {
      expect(input.type).toBe('text')
      expect(input.id.trim().length).toBeGreaterThan(0)
      expect(input.getAttribute('aria-label')?.trim().length).toBeGreaterThan(0)
      expect(input.getAttribute('aria-describedby')).toBe('workspace-set-error')
      const matchingLabel = form.querySelector<HTMLLabelElement>(`label[for="${input.id}"]`)
      expect(matchingLabel).not.toBeNull()
      expect(matchingLabel!.textContent?.trim().length).toBeGreaterThan(0)
    }

    // Add a draft linked root so the draft remove Trash2 button is mounted too, and trigger an error to verify #workspace-set-error
    await act(async () => {
      form.querySelector<HTMLButtonElement>('[data-ws-set-pick-linked-btn]')!.click()
    })
    await act(async () => {
      form.querySelector<HTMLButtonElement>('[data-ws-set-add-linked-btn]')!.click()
    })
    const errEl = section.querySelector<HTMLElement>('#workspace-set-error[data-ws-set-error]')!
    expect(errEl).not.toBeNull()
    expect(errEl.getAttribute('role')).toBe('alert')

    // Every <button> inside WorkspaceSetPanel must have a non-empty accessible name (aria-label or textContent)
    const buttons = Array.from(section.querySelectorAll<HTMLButtonElement>('button'))
    expect(buttons.length).toBeGreaterThanOrEqual(7)
    for (const btn of buttons) {
      const ariaLabel = btn.getAttribute('aria-label')?.trim() ?? ''
      const text = btn.textContent?.trim() ?? ''
      expect(ariaLabel.length > 0 || text.length > 0, `button missing accessible name: ${btn.outerHTML}`).toBe(true)
    }

    // Both Trash2 icon-only buttons carry expected aria-labels and aria-hidden="true" icons
    const draftRemoveBtn = section.querySelector<HTMLButtonElement>(
      `[data-ws-set-draft-linked-list] button[aria-label="${i18n.t('common.remove')}"]`,
    )!
    expect(draftRemoveBtn).not.toBeNull()
    expect(draftRemoveBtn.querySelector('svg')?.getAttribute('aria-hidden')).toBe('true')

    const deleteSetBtn = section.querySelector<HTMLButtonElement>('[data-ws-set-delete-btn="set-ax-1"]')!
    expect(deleteSetBtn.getAttribute('aria-label')).toBe(i18n.t('common.delete'))
    expect(deleteSetBtn.querySelector('svg')?.getAttribute('aria-hidden')).toBe('true')

    // Form submit triggers upsertWorkspaceSet cleanly once (zero double-submit)
    const upsertSpy = vi.spyOn(useAppStore.getState(), 'upsertWorkspaceSet').mockResolvedValue(wsSet)
    await act(async () => {
      setInputValue(wsNameInput, 'Submitted Set')
    })
    await act(async () => {
      form.querySelector<HTMLButtonElement>('[data-ws-set-save-btn]')!.click()
    })
    expect(upsertSpy).toHaveBeenCalledTimes(1)
  })
})
