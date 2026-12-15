// Bot Detail Tab 5: Dual-Layer Memory (Workspace Memory > Global Memory, 5s Toast Undo).
import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { Bot, WorkspaceScope } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { readableWorkspaceName } from '@/lib/workspaceScope'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { Segmented, SegmentedItem } from '@/components/ui/toggle-group'
import { MemoryListPanel } from './MemoryListPanel'

export function BotMemoryTab({
  bot,
  activeWorkspaceScope,
}: {
  bot: Bot
  activeWorkspaceScope: WorkspaceScope | null
}) {
  const { t } = useTranslation()
  const memories = useAppStore((s) => s.memories)
  const [memoryLayer, setMemoryLayer] = useState<'workspace' | 'global'>('workspace')

  const workspaceMemories = useMemo(() => {
    if (!activeWorkspaceScope || activeWorkspaceScope.kind === 'unbound') return []
    return memories.filter(
      (m) => m.scope.kind === 'workspace' && m.scope.scope_id === activeWorkspaceScope.scope_id,
    )
  }, [memories, activeWorkspaceScope])

  const globalMemories = useMemo(
    () =>
      memories.filter(
        (m) =>
          m.scope.kind === 'user_preference' ||
          (m.scope.kind === 'bot_experience' && m.scope.bot_id === bot.bot_id),
      ),
    [memories, bot.bot_id],
  )

  return (
    <Card data-bot-card="memory">
      <CardHeader className="flex flex-row flex-wrap items-center justify-between gap-2">
        <div>
          <CardTitle>{t('bots.cardMemoryTitle')}</CardTitle>
          <p className="text-[12px] text-ink-3">{t('bots.memoryPrecedence')}</p>
        </div>
        <Segmented
          value={memoryLayer}
          onValueChange={(v) => setMemoryLayer(v as 'workspace' | 'global')}
          aria-label={t('bots.cardMemoryTitle')}
        >
          <SegmentedItem value="workspace">
            {t('bots.memoryTabWorkspace')}
            {activeWorkspaceScope && activeWorkspaceScope.kind !== 'unbound'
              ? ` (${readableWorkspaceName(activeWorkspaceScope, t('chat.workspaceBoundLabel'))})`
              : ''}
          </SegmentedItem>
          <SegmentedItem value="global">{t('bots.memoryTabGlobal')}</SegmentedItem>
        </Segmented>
      </CardHeader>
      <CardContent>
        {memoryLayer === 'workspace' ? (
          <MemoryListPanel
            entries={workspaceMemories}
            scope={
              activeWorkspaceScope && activeWorkspaceScope.kind !== 'unbound'
                ? { kind: 'workspace', scope_id: activeWorkspaceScope.scope_id }
                : null
            }
            emptyHint={t('bots.memoryUnboundHint')}
          />
        ) : (
          <MemoryListPanel
            entries={globalMemories}
            scope={{ kind: 'bot_experience', bot_id: bot.bot_id }}
          />
        )}
      </CardContent>
    </Card>
  )
}
