// Bot Detail Tab 3: Independent Capabilities Mounting (Skills + Default Workspace #232 e2697 safe
// + Mounted Connectors / MCP neutral summary).
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { FolderGit2, Plug, Puzzle, Shield } from 'lucide-react'
import type { Bot, ToolPermissionProfile, WorkspaceScope, WorkspaceScopeId } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { readableWorkspaceName } from '@/lib/workspaceScope'
import { Icon } from '@/components/Icon'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { StyledSelect } from '@/components/ui/native-select'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { Segmented, SegmentedItem } from '@/components/ui/toggle-group'
import { Spinner } from '@/components/ui/spinner'
import { GitHubAvatar } from '@/components/ui/GitHubAvatar'
import { toastError, toastOk } from '@/toast'

export function BotCapabilitiesTab({
  bot,
  activeWorkspaceScope,
}: {
  bot: Bot
  activeWorkspaceScope: WorkspaceScope | null
}) {
  const { t } = useTranslation()
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const updateBotSettings = useAppStore((s) => s.updateBotSettings)
  const skillManifests = useAppStore((s) => s.skillManifests)
  const botScopedBindings = useAppStore((s) => s.skillBindingsByBot[bot.bot_id])
  const skillBindings = useAppStore((s) => s.skillBindings)
  const skillUpdatingKey = useAppStore((s) => s.skillUpdatingKey)
  const refreshSkills = useAppStore((s) => s.refreshSkills)
  const bindBotSkill = useAppStore((s) => s.bindBotSkill)
  const unbindBotSkill = useAppStore((s) => s.unbindBotSkill)
  const settingsOpen = useAppStore((s) => s.settingsOpen)
  const connectors = useAppStore((s) => s.connectors)
  const mcpServers = useAppStore((s) => s.mcpServers)
  const openSettingsOnTab = useAppStore((s) => s.openSettingsOnTab)

  const [savingWs, setSavingWs] = useState(false)
  const [savingPerm, setSavingPerm] = useState(false)
  const [permFeedback, setPermFeedback] = useState<{ tone: 'ok' | 'err'; text: string } | null>(null)
  const prevSettingsOpenRef = useRef(settingsOpen)

  const effectiveWorkspaceScopeId =
    bot.default_workspace_id ??
    (activeWorkspaceScope && activeWorkspaceScope.kind !== 'unbound'
      ? activeWorkspaceScope.scope_id
      : null)

  useEffect(() => {
    void refreshSkills(effectiveWorkspaceScopeId, bot.bot_id, {
      preserveManifests: effectiveWorkspaceScopeId == null,
    })
  }, [bot.bot_id, effectiveWorkspaceScopeId, refreshSkills])

  useEffect(() => {
    const wasOpen = prevSettingsOpenRef.current
    prevSettingsOpenRef.current = settingsOpen
    if (wasOpen && !settingsOpen) {
      void refreshSkills(effectiveWorkspaceScopeId, bot.bot_id, {
        preserveManifests: effectiveWorkspaceScopeId == null,
      })
    }
  }, [settingsOpen, bot.bot_id, effectiveWorkspaceScopeId, refreshSkills])

  const effectiveSkillBindings = useMemo(() => {
    if (botScopedBindings !== undefined) return botScopedBindings
    return skillBindings.filter((b) => b.target.kind === 'bot' && b.target.bot_id === bot.bot_id)
  }, [botScopedBindings, skillBindings, bot.bot_id])

  const visibleSkillManifests = useMemo(() => {
    return skillManifests.filter((sk) => {
      if (sk.scope.kind === 'global') return true
      if (sk.scope.kind === 'bot') return sk.scope.bot_id === bot.bot_id
      return (
        effectiveWorkspaceScopeId != null &&
        sk.scope.workspace_scope_id === effectiveWorkspaceScopeId
      )
    })
  }, [skillManifests, effectiveWorkspaceScopeId, bot.bot_id])

  const hasWorkspaceSkills = visibleSkillManifests.some((sk) => sk.scope.kind === 'workspace')

  const handlePermissionChange = async (nextKind: 'standard_workspace' | 'read_only') => {
    if (savingPerm || bot.tool_permissions.kind === nextKind) return
    setSavingPerm(true)
    setPermFeedback(null)
    try {
      const nextProfile: ToolPermissionProfile = { kind: nextKind }
      const saved = await updateBotSettings(bot, { tool_permissions: nextProfile })
      if (saved) {
        const msg = t('bots.permissionSaved')
        setPermFeedback({ tone: 'ok', text: msg })
        toastOk(msg)
      } else {
        const msg = t('bots.permissionSaveFailed')
        setPermFeedback({ tone: 'err', text: msg })
        toastError(msg)
      }
    } finally {
      setSavingPerm(false)
    }
  }

  const handleDefaultWorkspaceChange = async (nextScopeId: string) => {
    setSavingWs(true)
    try {
      const saved = await updateBotSettings(bot, {
        default_workspace_id_changed: true,
        default_workspace_id: nextScopeId ? (nextScopeId as WorkspaceScopeId) : null,
      })
      if (saved) {
        const nextEffectiveScopeId =
          saved.default_workspace_id ??
          (activeWorkspaceScope && activeWorkspaceScope.kind !== 'unbound'
            ? activeWorkspaceScope.scope_id
            : null)
        void refreshSkills(nextEffectiveScopeId, saved.bot_id, { preserveManifests: false })
        toastOk(t('bots.defaultWorkspaceSaved'))
      } else {
        toastError(t('bots.defaultWorkspaceSaveFailed'))
      }
    } finally {
      setSavingWs(false)
    }
  }

  return (
    <div className="flex flex-col gap-4" data-slot="bot-w3-capabilities-panel">
      {/* Tool Permission Profile (Standard Workspace vs Read-Only) */}
      <Card data-slot="bot-tool-permissions-card">
        <CardHeader className="pb-2">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <CardTitle className="flex items-center gap-2 text-[13.5px]">
              <Shield className="size-3.5 text-ink-2" />
              <span>{t('bots.toolPermissionsLabel')}</span>
            </CardTitle>
            <Badge variant="neutral" data-bot-current-permission={bot.tool_permissions.kind}>
              {bot.tool_permissions.kind === 'read_only'
                ? t('bots.permReadOnlyBadge')
                : t('bots.permStandardBadge')}
            </Badge>
          </div>
          <p className="text-[11.5px] text-ink-3">{t('bots.toolPermissionsDesc')}</p>
        </CardHeader>
        <CardContent className="flex flex-wrap items-center gap-2 pt-0">
          <Segmented
            aria-label={t('bots.toolPermissionsLabel')}
            value={bot.tool_permissions.kind}
            onValueChange={(next) => {
              if (next === 'standard_workspace' || next === 'read_only') {
                void handlePermissionChange(next)
              }
            }}
          >
            {(
              [
                { kind: 'standard_workspace' as const, label: t('bots.permStandardWorkspace') },
                { kind: 'read_only' as const, label: t('bots.permReadOnly') },
              ] as const
            ).map((opt) => (
              <SegmentedItem
                key={opt.kind}
                value={opt.kind}
                disabled={savingPerm}
                data-bot-permission-option={opt.kind}
              >
                {opt.label}
              </SegmentedItem>
            ))}
          </Segmented>
          {savingPerm && <Spinner size={12} />}
          {permFeedback && (
            <span
              role={permFeedback.tone === 'err' ? 'alert' : 'status'}
              data-bot-permission-feedback={permFeedback.tone}
              className={permFeedback.tone === 'err' ? 'text-[11.5px] text-red-ink' : 'text-[11.5px] text-green-ink'}
            >
              {permFeedback.text}
            </span>
          )}
        </CardContent>
      </Card>

      {/* Skills Binding Strip */}
      <Card data-slot="bot-skills-strip">
        <CardHeader className="pb-2">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <CardTitle className="flex items-center gap-2 text-[13.5px]">
              <Puzzle className="size-3.5 text-ink-2" />
              <span>{t('skills.botStripTitle')}</span>
            </CardTitle>
            <Button size="xs" variant="ghost" onClick={() => openSettingsOnTab('skills')}>
              {t('settings.tabSkills')}
            </Button>
          </div>
          <p className="text-[11.5px] text-ink-3">{t('skills.botStripHint')}</p>
        </CardHeader>
        <CardContent className="flex flex-col gap-2 pt-0">
          {visibleSkillManifests.length === 0 ? (
            <span className="text-[12px] text-ink-3">{t('skills.empty')}</span>
          ) : (
            <div className="flex flex-wrap gap-1.5">
              {visibleSkillManifests.map((sk) => {
                const matchingBinding = effectiveSkillBindings.find(
                  (b) =>
                    b.target.kind === 'bot' &&
                    b.target.bot_id === bot.bot_id &&
                    b.skill_name === sk.name,
                )
                const isBound = Boolean(matchingBinding?.enabled)
                const needsReconfirm = Boolean(
                  matchingBinding &&
                    !matchingBinding.enabled &&
                    matchingBinding.content_digest !== sk.content_digest,
                )
                const busy = skillUpdatingKey === `${bot.bot_id}:${sk.name}`
                const wsScopeId =
                  sk.scope.kind === 'workspace'
                    ? sk.scope.workspace_scope_id
                    : effectiveWorkspaceScopeId
                return (
                  <Button
                    key={sk.name}
                    type="button"
                    size="xs"
                    variant={isBound ? 'primary' : 'default'}
                    loading={busy}
                    aria-pressed={isBound}
                    data-bot-skill={sk.name}
                    data-skill-bound={isBound ? 'true' : 'false'}
                    data-skill-reconfirm={needsReconfirm ? sk.name : undefined}
                    onClick={() => {
                      if (isBound) {
                        void unbindBotSkill(bot.bot_id, sk.name, wsScopeId)
                      } else {
                        void bindBotSkill(bot.bot_id, sk.name, sk.content_digest, wsScopeId)
                      }
                    }}
                  >
                    {isBound && <Icon name="check" size={11} />}
                    <span className="font-mono">{sk.name}</span>
                    {needsReconfirm && (
                      <Badge
                        variant="neutral"
                        data-skill-reconfirm-badge={sk.name}
                        className="ml-1 h-[18px] px-1.5 text-[10px] text-orange-ink"
                      >
                        <Dot tone="warn" />
                        <span>{t('skills.reconfirmChangedBadge')}</span>
                      </Badge>
                    )}
                  </Button>
                )
              })}
            </div>
          )}
          {(visibleSkillManifests.length === 0 || !hasWorkspaceSkills) && (
            <p data-skills-workspace-rebind-hint className="text-[11.5px] text-ink-3">
              {t('skills.workspaceReselectHint')}
            </p>
          )}
        </CardContent>
      </Card>

      {/* Default Workspace Binding (#232 e2697 explicit-change contract) */}
      <Card>
        <CardHeader className="pb-2">
          <CardTitle className="flex items-center gap-2 text-[13.5px]">
            <FolderGit2 className="size-3.5 text-ink-2" />
            <span>{t('bots.defaultWorkspaceTitle')}</span>
          </CardTitle>
        </CardHeader>
        <CardContent className="flex flex-wrap items-center justify-between gap-2 pt-0">
          <p className="text-[11.5px] text-ink-2">{t('bots.defaultWorkspaceDesc')}</p>
          <div className="w-56">
            <StyledSelect
              aria-label={t('bots.defaultWorkspaceTitle')}
              data-bot-default-workspace-select
              size="sm"
              disabled={savingWs}
              value={bot.default_workspace_id ?? ''}
              onValueChange={(v) => void handleDefaultWorkspaceChange(v)}
              options={[
                { value: '', label: t('bots.defaultWorkspaceNone') },
                ...boundWorkspaces.map((ws) => ({
                  value: ws.scope_id,
                  label: readableWorkspaceName(ws, t('chat.workspaceBoundLabel')),
                })),
              ]}
            />
          </div>
        </CardContent>
      </Card>

      {/* Mounted Connectors & MCP Servers Summary (factual read-only view + direct Settings jump) */}
      <Card>
        <CardHeader className="pb-2">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <CardTitle className="flex items-center gap-2 text-[13.5px]">
              <Plug className="size-3.5 text-ink-2" />
              <span>{t('bots.tabCapabilities')}</span>
            </CardTitle>
            <div className="flex items-center gap-1.5">
              <Button size="xs" variant="ghost" onClick={() => openSettingsOnTab('connectors')}>
                {t('settings.tabConnectors')}
              </Button>
              <Button size="xs" variant="ghost" onClick={() => openSettingsOnTab('mcp')}>
                {t('settings.tabMcp')}
              </Button>
            </div>
          </div>
        </CardHeader>
        <CardContent className="flex flex-wrap gap-1.5 pt-0">
          {connectors.length === 0 && mcpServers.length === 0 ? (
            <span className="text-[12px] text-ink-3">{t('connectors.empty')}</span>
          ) : (
            <>
              {connectors.map((c) => {
                const isConnectedGitHub = c.kind === 'github' && c.status === 'connected'
                return (
                  <Badge
                    key={c.id}
                    variant="neutral"
                    data-bot-connector-badge={c.kind}
                    className={isConnectedGitHub ? 'pl-0.5' : undefined}
                    title={isConnectedGitHub ? (c.account_display ?? c.display_name) : undefined}
                  >
                    {isConnectedGitHub ? (
                      <GitHubAvatar
                        size={20}
                        avatarHash={c.avatar_hash}
                        handle={c.account_display}
                        title={c.account_display ?? c.display_name}
                      />
                    ) : (
                      <Dot tone={c.status === 'connected' ? 'on' : 'off'} />
                    )}
                    <span>{c.display_name}</span>
                    {isConnectedGitHub && <Dot tone="on" />}
                  </Badge>
                )
              })}
              {mcpServers.map((m) => (
                <Badge key={m.server_id} variant="neutral">
                  <Dot tone={m.enabled ? 'on' : 'off'} />
                  <span className="font-mono">{m.name}</span>
                </Badge>
              ))}
            </>
          )}
        </CardContent>
      </Card>
    </div>
  )
}
