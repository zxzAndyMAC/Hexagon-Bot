// Global Command Palette (mod+K) reusing shared Dialog + Command (cmdk).
import { useTranslation } from 'react-i18next'
import { useAppStore } from '@/store'
import { readableWorkspaceName } from '@/lib/workspaceScope'
import { bindingFor } from '@/keymap'
import { LOCALE_LABELS, SUPPORTED, setLang } from '@/i18n'
import { Icon } from '@/components/Icon'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import { Command, CommandEmpty, CommandGroup, CommandInput, CommandItem, CommandList } from '@/components/ui/command'
import { Kbd, ShortcutKbd } from '@/components/ui/kbd'

export function CommandPalette() {
  const { t } = useTranslation()
  const open = useAppStore((s) => s.commandPaletteOpen)
  const setOpen = useAppStore((s) => s.setCommandPaletteOpen)
  const setSettingsOpen = useAppStore((s) => s.setSettingsOpen)
  const activeView = useAppStore((s) => s.activeView)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const createNewSession = useAppStore((s) => s.createNewSession)
  const toggleSidebar = useAppStore((s) => s.toggleSidebar)
  const toggleBrowserSidecar = useAppStore((s) => s.toggleBrowserSidecar)
  const toggleFocusMode = useAppStore((s) => s.toggleFocusMode)
  const setThemePref = useAppStore((s) => s.setThemePref)
  const sessions = useAppStore((s) => s.sessions)
  const snapshots = useAppStore((s) => s.snapshots)
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const selectSession = useAppStore((s) => s.selectSession)
  const bots = useAppStore((s) => s.bots)
  const groups = useAppStore((s) => s.groups)
  const selectGroup = useAppStore((s) => s.selectGroup)
  const debugLoggingEnabled = useAppStore((s) => Boolean(s.debugLogStatus?.enabled))
  const setDebugLogging = useAppStore((s) => s.setDebugLogging)
  const exportDebugBundle = useAppStore((s) => s.exportDebugBundle)
  const probeAllBackends = useAppStore((s) => s.probeAllBackends)
  const pickAndBindWorkspace = useAppStore((s) => s.pickAndBindWorkspace)
  const sidecarOpen = useAppStore((s) => s.sidecarOpen)
  const sidecarFullWidth = useAppStore((s) => s.sidecarFullWidth)
  const toggleSidecarFullWidth = useAppStore((s) => s.toggleSidecarFullWidth)
  const setSidecarOpen = useAppStore((s) => s.setSidecarOpen)
  const setSidecarTab = useAppStore((s) => s.setSidecarTab)
  const requestWorkspacePopoverOpen = useAppStore((s) => s.requestWorkspacePopoverOpen)
  const requestContextPopoverOpen = useAppStore((s) => s.requestContextPopoverOpen)
  const refreshMcpServers = useAppStore((s) => s.refreshMcpServers)
  const refreshSkills = useAppStore((s) => s.refreshSkills)
  const ptyDrawerOpen = useAppStore((s) => s.ptyDrawerOpen)
  const ptySession = useAppStore((s) => s.ptySession)
  const setPtyDrawerOpen = useAppStore((s) => s.setPtyDrawerOpen)
  const startPtySession = useAppStore((s) => s.startPtySession)
  const refreshUpgradeStatus = useAppStore((s) => s.refreshUpgradeStatus)
  const refreshRecoveryCheckpoints = useAppStore((s) => s.refreshRecoveryCheckpoints)
  const setSearchModalOpen = useAppStore((s) => s.setSearchModalOpen)
  const downloadSessionMarkdown = useAppStore((s) => s.downloadSessionMarkdown)
  const pushToast = useAppStore((s) => s.pushToast)

  const activeWorkspace = activeSessionId
    ? (snapshots[activeSessionId]?.summary.workspace ?? { kind: 'unbound' as const })
    : { kind: 'unbound' as const }
  const activeSessionArchived = activeSessionId
    ? Boolean(
        snapshots[activeSessionId]?.summary.archived ??
          sessions.find((s) => s.session_id === activeSessionId)?.archived,
      )
    : false
  const isGitRepo = activeWorkspace.kind === 'git_repo'

  const run = (fn: () => void) => {
    setOpen(false)
    fn()
  }

  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogContent className="w-[min(560px,calc(100vw-32px))] gap-0 overflow-hidden p-0" data-slot="command-palette">
        <DialogTitle className="sr-only">{t('palette.title')}</DialogTitle>
        <DialogDescription className="sr-only">{t('palette.placeholder')}</DialogDescription>
        <Command>
          <CommandInput placeholder={t('palette.placeholder')} trailing={<Kbd>Esc</Kbd>} />
          <CommandList>
            <CommandEmpty>{t('palette.empty')}</CommandEmpty>

            <CommandGroup heading={t('palette.groupNavigation')}>
              <CommandItem onSelect={() => run(() => setActiveView('chat'))}>
                <Icon name="message" size={14} className="text-ink-2" />
                <span className="flex-1">{t('sidebar.navChat')}</span>
                <ShortcutKbd binding={bindingFor('viewChat')} />
              </CommandItem>
              <CommandItem onSelect={() => run(() => setActiveView('bots'))}>
                <Icon name="bot" size={14} className="text-ink-2" />
                <span className="flex-1">{t('sidebar.navBots')}</span>
                <ShortcutKbd binding={bindingFor('viewBots')} />
              </CommandItem>
              <CommandItem onSelect={() => run(() => setActiveView('usage'))}>
                <Icon name="chart-column" size={14} className="text-ink-2" />
                <span className="flex-1">{t('sidebar.navUsage')}</span>
                <ShortcutKbd binding={bindingFor('viewUsage')} />
              </CommandItem>
            </CommandGroup>

            <CommandGroup heading={t('palette.groupActions')}>
              <CommandItem
                data-cmd-new-chat
                keywords={['new chat', 'new conversation', '新建对话', '新对话', '新建聊天', '新增對話', '新しい会話']}
                onSelect={() => run(() => { void createNewSession() })}
              >
                <Icon name="plus" size={14} className="text-ink-2" />
                <span className="flex-1">{t('keys.newChat')}</span>
                <ShortcutKbd binding={bindingFor('newChat')} />
              </CommandItem>
              {Boolean(activeSessionId) && !activeSessionArchived && (
                <CommandItem
                  data-cmd-rotate-context-epoch
                  keywords={[
                    '新会话', '切新会话', '开新会话', '轮换会话', '轮换', '分段', '会话分段',
                    '新會話', '切新會話', '開新會話', '開新對話', '輪換會話',
                    'rotate', 'new session', 'new epoch', 'epoch', 'handoff', 'context', 'segment', 'reset context',
                  ]}
                  onSelect={() =>
                    run(() => {
                      if (activeView !== 'chat') setActiveView('chat')
                      if (sidecarOpen && sidecarFullWidth) toggleSidecarFullWidth()
                      setTimeout(() => {
                        requestContextPopoverOpen()
                      }, 0)
                    })
                  }
                >
                  <Icon name="layers" size={14} className="text-ink-2" />
                  <span className="flex-1">{t('palette.cmdRotateContextEpoch')}</span>
                  <ShortcutKbd binding={bindingFor('rotateContextEpoch')} />
                </CommandItem>
              )}
              <CommandItem
                data-cmd-search-history
                keywords={['search', 'history', 'find', 'fts', 'messages', 'sessions']}
                onSelect={() => run(() => setSearchModalOpen(true))}
              >
                <Icon name="search" size={14} className="text-ink-2" />
                <span className="flex-1">{t('palette.cmdSearchHistory')}</span>
                <ShortcutKbd binding={bindingFor('searchHistory')} />
              </CommandItem>
              {activeSessionId && (
                <CommandItem
                  data-cmd-export-markdown
                  keywords={['export', 'markdown', 'download', 'session', 'transcript']}
                  onSelect={() => run(() => { void downloadSessionMarkdown(activeSessionId) })}
                >
                  <Icon name="export" size={14} className="text-ink-2" />
                  <span className="flex-1">{t('palette.cmdExportMarkdown')}</span>
                </CommandItem>
              )}
              <CommandItem
                data-cmd-ai-compose
                keywords={['ai', 'bot', 'group', 'compose', 'create']}
                onSelect={() =>
                  run(() => {
                    setActiveView('bots')
                    setTimeout(() => {
                      document.getElementById('ai-compose-input')?.focus()
                    }, 0)
                  })
                }
              >
                <Icon name="sparkle" size={14} className="text-accent-ink" />
                <span className="flex-1">{t('palette.cmdAiCompose')}</span>
                <ShortcutKbd binding={bindingFor('aiCreateBotOrGroup')} />
              </CommandItem>
              <CommandItem
                data-cmd-group-coordinator
                keywords={['coordinator', 'lead', 'lead_bot', 'group', 'routing', '总控', '总控模式', '主控']}
                onSelect={() =>
                  run(() => {
                    const activeTarget = activeSessionId
                      ? (snapshots[activeSessionId]?.summary.target ??
                        sessions.find((s) => s.session_id === activeSessionId)?.target)
                      : undefined
                    const targetGroupId =
                      activeTarget?.kind === 'group_chat'
                        ? activeTarget.group_id
                        : groups[0]?.group_id ?? null
                    if (targetGroupId) selectGroup(targetGroupId)
                    setActiveView('bots')
                    setTimeout(() => {
                      document.getElementById('group-coordinator-section')?.scrollIntoView?.({
                        behavior: 'smooth',
                        block: 'start',
                      })
                    }, 0)
                  })
                }
              >
                <Icon name="users" size={14} className="text-ink-2" />
                <span className="flex-1">{t('palette.cmdGroupCoordinator')}</span>
              </CommandItem>
              <CommandItem
                data-cmd-bind-workspace
                keywords={['bind', 'directory', 'folder', 'workspace']}
                onSelect={() =>
                  run(() => {
                    void pickAndBindWorkspace(activeSessionId)
                  })
                }
              >
                <Icon name="folder" size={14} className="text-ink-2" />
                <span className="flex-1">{t('palette.cmdBindWorkspace')}</span>
              </CommandItem>
              <CommandItem
                data-cmd-workspace-sets
                keywords={['workspace', 'set', 'sets', 'multi-repo', 'linked', 'repositories', '多仓', '工作区集合', '关联仓库']}
                onSelect={() =>
                  run(() => {
                    setActiveView('projects')
                    setTimeout(() => {
                      document.getElementById('workspace-set-panel')?.scrollIntoView?.({ behavior: 'smooth', block: 'start' })
                    }, 0)
                  })
                }
              >
                <Icon name="folder" size={14} className="text-ink-2" />
                <span className="flex-1">{t('palette.cmdWorkspaceSets')}</span>
              </CommandItem>
              <CommandItem
                data-cmd-probe-engines
                keywords={['probe', 'engine', 'backend', 'check', 'refresh']}
                onSelect={() =>
                  run(() => {
                    void probeAllBackends({ notify: true })
                  })
                }
              >
                <Icon name="refresh" size={14} className="text-ink-2" />
                <span className="flex-1">{t('palette.cmdProbeEngines')}</span>
              </CommandItem>
              <CommandItem
                data-cmd-toggle-debug
                keywords={['debug', 'log', 'logging', 'jsonl', 'diagnostics']}
                onSelect={() =>
                  run(() => {
                    void setDebugLogging(!debugLoggingEnabled)
                  })
                }
              >
                <Icon name="logs" size={14} className="text-ink-2" />
                <span className="flex-1">{t('palette.cmdToggleDebug')}</span>
                <span className="text-[11.5px] text-ink-3">
                  {debugLoggingEnabled ? t('debugLogs.stateOn') : t('debugLogs.stateOff')}
                </span>
              </CommandItem>
              <CommandItem
                data-cmd-export-debug
                keywords={['export', 'diagnostic', 'bundle', 'redacted', 'debug', 'logs']}
                onSelect={() =>
                  run(() => {
                    void exportDebugBundle(null)
                  })
                }
              >
                <Icon name="export" size={14} className="text-ink-2" />
                <span className="flex-1">{t('palette.cmdExportDebug')}</span>
              </CommandItem>
              <CommandItem
                data-cmd-open-browser
                keywords={['browser', 'cua', 'annotate', 'sidecar', 'devtools']}
                onSelect={() =>
                  run(() => {
                    setSidecarTab('browser')
                    toggleBrowserSidecar()
                  })
                }
              >
                <Icon name="web" size={14} className="text-ink-2" />
                <span className="flex-1">{t('palette.cmdOpenBrowser')}</span>
                <ShortcutKbd binding={bindingFor('toggleBrowserSidecar')} />
              </CommandItem>
              <CommandItem
                data-cmd-switch-worktree
                keywords={['git', 'worktree', 'branch', 'switch', 'create']}
                onSelect={() =>
                  run(() => {
                    if (isGitRepo) {
                      requestWorkspacePopoverOpen()
                    } else {
                      pushToast({ tone: 'info', text: t('palette.gitRequiredHint') })
                      requestWorkspacePopoverOpen()
                    }
                  })
                }
              >
                <Icon name="branch" size={14} className="text-ink-2" />
                <span className="flex-1">{t('palette.cmdSwitchWorktree')}</span>
              </CommandItem>
              <CommandItem
                data-cmd-view-github
                keywords={['github', 'pr', 'pull request', 'checks', 'ci', 'git']}
                onSelect={() =>
                  run(() => {
                    if (isGitRepo) {
                      setSidecarTab('git')
                      setSidecarOpen(true)
                    } else {
                      pushToast({ tone: 'info', text: t('palette.gitRequiredHint') })
                      requestWorkspacePopoverOpen()
                    }
                  })
                }
              >
                <Icon name="diff" size={14} className="text-ink-2" />
                <span className="flex-1">{t('palette.cmdViewGitHub')}</span>
              </CommandItem>
              <CommandItem
                data-cmd-manage-mcp-skills
                keywords={['mcp', 'skills', 'servers', 'tools', 'multiplexer']}
                onSelect={() =>
                  run(() => {
                    setActiveView('usage')
                    void refreshMcpServers(null)
                    void refreshSkills(null, null)
                    setTimeout(() => {
                      document.getElementById('mcp-skills-section')?.scrollIntoView?.({ behavior: 'smooth', block: 'start' })
                    }, 0)
                  })
                }
              >
                <Icon name="plug" size={14} className="text-ink-2" />
                <span className="flex-1">{t('palette.cmdManageMcpSkills')}</span>
              </CommandItem>
              <CommandItem
                data-cmd-open-pty
                keywords={['terminal', 'pty', 'shell', 'console', 'osc']}
                onSelect={() =>
                  run(() => {
                    if (ptyDrawerOpen) {
                      setPtyDrawerOpen(false)
                    } else if (!ptySession || ptySession.state !== 'running') {
                      void startPtySession({ cols: 100, rows: 24 })
                    } else {
                      setPtyDrawerOpen(true)
                    }
                  })
                }
              >
                <Icon name="terminal" size={14} className="text-ink-2" />
                <span className="flex-1">{t('palette.cmdOpenPty')}</span>
              </CommandItem>
              <CommandItem
                data-cmd-check-updates-recovery
                keywords={['update', 'upgrade', 'version', 'recovery', 'checkpoint', 'restart']}
                onSelect={() =>
                  run(() => {
                    void Promise.all([refreshUpgradeStatus(), refreshRecoveryCheckpoints(false)]).then(([, queue]) => {
                      const unresolved = (queue?.entries ?? []).filter(
                        (e) => e.status !== 'completed' && e.status !== 'cancelled' && e.disposition.kind !== 'terminal',
                      )
                      if (unresolved.length > 0) {
                        setSettingsOpen(false)
                      } else {
                        setSettingsOpen(true)
                      }
                    })
                  })
                }
              >
                <Icon name="shield" size={14} className="text-ink-2" />
                <span className="flex-1">{t('palette.cmdCheckUpdatesRecovery')}</span>
              </CommandItem>
              <CommandItem onSelect={() => run(toggleSidebar)}>
                <Icon name="panel-left" size={14} className="text-ink-2" />
                <span className="flex-1">{t('keys.toggleSidebar')}</span>
                <ShortcutKbd binding={bindingFor('toggleSidebar')} />
              </CommandItem>
              <CommandItem onSelect={() => run(toggleFocusMode)}>
                <Icon name="focus" size={14} className="text-ink-2" />
                <span className="flex-1">{t('keys.focusMode')}</span>
                <ShortcutKbd binding={bindingFor('focusMode')} />
              </CommandItem>
            </CommandGroup>

            {sessions.length > 0 && (
              <CommandGroup heading={t('palette.groupSessions')}>
                {sessions.slice(0, 8).map((sess) => (
                  <CommandItem
                    key={sess.session_id}
                    onSelect={() =>
                      run(() => {
                        setActiveView('chat')
                        void selectSession(sess.session_id)
                      })
                    }
                  >
                    <Icon name="message" size={14} className="text-ink-3" />
                    <span className="flex-1 truncate">{sess.title}</span>
                    {sess.workspace.kind !== 'unbound' && (
                      <span className="font-mono text-[11px] text-ink-3" data-palette-workspace-name>
                        {readableWorkspaceName(sess.workspace, t('chat.workspaceBoundLabel'))}
                      </span>
                    )}
                  </CommandItem>
                ))}
              </CommandGroup>
            )}

            {(bots.length > 0 || groups.length > 0) && (
              <CommandGroup heading={t('palette.groupTargets')}>
                {bots.map((bot) => (
                  <CommandItem
                    key={bot.bot_id}
                    onSelect={() =>
                      run(() => {
                        void createNewSession({ kind: 'direct_bot', bot_id: bot.bot_id }, { kind: 'unbound' }, bot.display_name)
                      })
                    }
                  >
                    <Icon name="bot" size={14} className="text-ink-2" />
                    <span className="flex-1">{bot.display_name}</span>
                    <span className="text-[11.5px] text-ink-3">{t('chat.targetDirect')}</span>
                  </CommandItem>
                ))}
                {groups.map((grp) => (
                  <CommandItem
                    key={grp.group_id}
                    onSelect={() =>
                      run(() => {
                        void createNewSession({ kind: 'group_chat', group_id: grp.group_id }, { kind: 'unbound' }, grp.display_name)
                      })
                    }
                  >
                    <Icon name="users" size={14} className="text-ink-2" />
                    <span className="flex-1">{grp.display_name}</span>
                    <span className="text-[11.5px] text-ink-3">{t('chat.targetGroup')}</span>
                  </CommandItem>
                ))}
              </CommandGroup>
            )}

            <CommandGroup heading={t('palette.groupPreferences')}>
              <CommandItem onSelect={() => run(() => setSettingsOpen(true))}>
                <Icon name="settings" size={14} className="text-ink-2" />
                <span className="flex-1">{t('settings.open')}</span>
                <ShortcutKbd binding={bindingFor('openSettings')} />
              </CommandItem>
              {(['light', 'dark', 'system'] as const).map((pref) => (
                <CommandItem key={pref} onSelect={() => run(() => setThemePref(pref))}>
                  <Icon name={pref === 'light' ? 'sun' : pref === 'dark' ? 'moon' : 'computer'} size={14} className="text-ink-2" />
                  <span className="flex-1">{t('palette.switchTheme', { theme: t(`theme.${pref}`) })}</span>
                </CommandItem>
              ))}
              {SUPPORTED.map((loc) => (
                <CommandItem key={loc} onSelect={() => run(() => { void setLang(loc) })}>
                  <Icon name="web" size={14} className="text-ink-2" />
                  <span className="flex-1">{t('palette.switchLang', { lang: LOCALE_LABELS[loc] })}</span>
                </CommandItem>
              ))}
            </CommandGroup>
          </CommandList>
        </Command>
      </DialogContent>
    </Dialog>
  )
}
