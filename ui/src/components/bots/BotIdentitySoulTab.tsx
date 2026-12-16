// Bot Detail Tab 1: Identity & Soul Markdown Editor + AI Polish preview.
import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { Bot, FallbackSlot } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { toastOk } from '@/toast'
import { resolveEffectiveBotRoute, setBotReasoningPref } from '@/lib/botReasoningPrefs'
import { Icon } from '@/components/Icon'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { Field, Input, Textarea } from '@/components/ui/input'
import { RouteTargetCascader } from '@/components/ui/RouteTargetCascader'

export function BotIdentitySoulTab({ bot }: { bot: Bot }) {
  const { t } = useTranslation()
  const backends = useAppStore((s) => s.backends)
  const fallbackChains = useAppStore((s) => s.fallbackChains)
  const saveFallbackChain = useAppStore((s) => s.saveFallbackChain)
  const soulPolishPreview = useAppStore((s) => s.soulPolishPreview)
  const saveBotIdentityAndSoul = useAppStore((s) => s.saveBotIdentityAndSoul)
  const polishBotSoul = useAppStore((s) => s.polishBotSoul)
  const clearSoulPolishPreview = useAppStore((s) => s.clearSoulPolishPreview)

  const [nameDraft, setNameDraft] = useState(bot.display_name)
  const [soulDraft, setSoulDraft] = useState(bot.soul.markdown)
  const [syncedBotKey, setSyncedBotKey] = useState(`${bot.bot_id}:${bot.soul.soul_rev}:${bot.display_name}:${bot.soul.markdown}`)
  const botSyncKey = `${bot.bot_id}:${bot.soul.soul_rev}:${bot.display_name}:${bot.soul.markdown}`
  if (botSyncKey !== syncedBotKey) {
    setSyncedBotKey(botSyncKey)
    setNameDraft(bot.display_name)
    setSoulDraft(bot.soul.markdown)
  }

  const currentChain = useMemo(
    () => fallbackChains.find((c) => c.chain_id === bot.fallback_chain_id) ?? fallbackChains[0] ?? null,
    [bot.fallback_chain_id, fallbackChains],
  )
  const primaryRoute = useMemo(
    () => resolveEffectiveBotRoute(bot, fallbackChains, backends),
    [bot, fallbackChains, backends],
  )

  const handlePrimaryRouteChange = async (next: { backendId: string; modelId: string; effort: string | null }) => {
    setBotReasoningPref(bot.bot_id, next)
    if (!currentChain) return
    const nextSlot0: FallbackSlot = currentChain.slots[0]
      ? {
          ...currentChain.slots[0],
          backend_id: next.backendId,
          model_id: next.modelId,
          effort: next.effort,
        }
      : {
          backend_id: next.backendId,
          model_id: next.modelId,
          effort: next.effort,
          permission_profile: 'standard_workspace',
          health: { kind: 'ready' },
        }
    const nextSlots: FallbackSlot[] = [nextSlot0, ...currentChain.slots.slice(1)]
    await saveFallbackChain(currentChain.chain_id, currentChain.name, currentChain.shared, nextSlots)
    toastOk(t('common.saved'))
  }

  const soulDirty = nameDraft !== bot.display_name || soulDraft !== bot.soul.markdown
  const estimatedSoulTokens = Math.max(1, Math.ceil(soulDraft.trim().length / 4))
  const soulWordCount = useMemo(() => {
    const trimmed = soulDraft.trim()
    return trimmed ? trimmed.split(/\s+/).length : 0
  }, [soulDraft])

  return (
    <Card data-bot-card="identity">
      <CardHeader className="flex flex-row flex-wrap items-center justify-between gap-2">
        <div>
          <CardTitle>{t('bots.cardIdentityTitle')}</CardTitle>
          <div className="mt-0.5 flex flex-wrap items-center gap-2 text-[11.5px] text-ink-2">
            <span className="font-mono">{t('bots.soulRev', { rev: bot.soul.soul_rev })}</span>
            <span>·</span>
            <span className="font-mono tabular-nums" data-soul-word-count>
              {soulWordCount === 1
                ? t('bots.soulWordsOne', { count: soulWordCount })
                : t('bots.soulWordsOther', { count: soulWordCount })}
            </span>
            <span>·</span>
            <span className="font-mono tabular-nums">
              {estimatedSoulTokens === 1
                ? t('bots.soulTokensOne', { count: estimatedSoulTokens })
                : t('bots.soulTokens', { count: estimatedSoulTokens })}
            </span>
            {soulDirty && (
              <Badge variant="neutral">
                <Dot tone="warn" />
                {t('common.unsaved')}
              </Badge>
            )}
          </div>
        </div>
      </CardHeader>

      <CardContent className="flex flex-col gap-3">
        <Field label={t('bots.displayName')}>
          <Input value={nameDraft} onChange={(e) => setNameDraft(e.target.value)} />
        </Field>
        <Field label={t('bots.primaryRouteLabel')}>
          <RouteTargetCascader
            variant="field"
            backends={backends}
            backendId={primaryRoute.backendId}
            modelId={primaryRoute.modelId}
            effort={primaryRoute.effort}
            ariaLabel={t('bots.primaryRouteLabel')}
            triggerDataAttrs={{ 'data-bot-primary-route-trigger': bot.bot_id }}
            onChange={(next) => void handlePrimaryRouteChange(next)}
          />
        </Field>
        <Field label={t('bots.soulLabel')}>
          <Textarea
            rows={8}
            className="font-mono text-[12.5px]"
            value={soulDraft}
            onChange={(e) => setSoulDraft(e.target.value)}
          />
        </Field>

        <div className="flex flex-wrap items-center gap-2">
          <Button size="xs" onClick={() => void polishBotSoul(bot.bot_id, { kind: 'clarify' })}>
            <Icon name="wand" size={12} />
            {t('bots.polishClarify')}
          </Button>
          <Button size="xs" onClick={() => void polishBotSoul(bot.bot_id, { kind: 'condense' })}>
            <Icon name="wand" size={12} />
            {t('bots.polishCondense')}
          </Button>
          <span className="flex-1" />
          {soulDirty && (
            <Button
              size="xs"
              variant="ghost"
              onClick={() => {
                setNameDraft(bot.display_name)
                setSoulDraft(bot.soul.markdown)
              }}
            >
              {t('common.discard')}
            </Button>
          )}
          <Button
            size="sm"
            variant="primary"
            disabled={!soulDirty}
            onClick={async () => {
              const ok = await saveBotIdentityAndSoul(bot.bot_id, nameDraft, soulDraft)
              if (ok) toastOk(t('common.saved'))
            }}
          >
            {t('bots.saveSoul')}
          </Button>
        </div>

        {soulPolishPreview && soulPolishPreview.bot_id === bot.bot_id && (
          <div className="rounded-[var(--r-sm)] bg-inset p-3 text-[12.5px]">
            <div className="mb-1.5 flex items-center justify-between gap-2">
              <span className="font-medium text-ink">
                {t('bots.polishPreviewTitle', {
                  before: soulPolishPreview.estimated_tokens_before,
                  after: soulPolishPreview.estimated_tokens_after,
                })}
              </span>
              <div className="flex gap-1.5">
                <Button size="xs" variant="ghost" onClick={clearSoulPolishPreview}>
                  {t('bots.polishDismiss')}
                </Button>
                <Button
                  size="xs"
                  variant="primary"
                  onClick={() => {
                    setSoulDraft(soulPolishPreview.proposed_markdown)
                    clearSoulPolishPreview()
                  }}
                >
                  {t('bots.polishApply')}
                </Button>
              </div>
            </div>
            <pre className="overflow-x-auto whitespace-pre-wrap font-mono text-[11.5px] text-ink-2">
              {soulPolishPreview.proposed_markdown}
            </pre>
          </div>
        )}
      </CardContent>
    </Card>
  )
}
