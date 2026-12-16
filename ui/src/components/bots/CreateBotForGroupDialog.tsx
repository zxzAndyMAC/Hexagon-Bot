// D47-4 "+ Create Bot & Add to Group" Radix Dialog reusing shared RouteTargetCascader.
// Strictly preserves #[serde(deny_unknown_fields)] safety: sends ONLY valid protocol fields on
// `upsert_bot`, `upsert_fallback_chain`, and `upsert_group`, and mirrors reasoning pref locally.
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Bot as BotIcon, X } from 'lucide-react'
import type { FallbackSlot, Group } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { setBotReasoningPref } from '@/lib/botReasoningPrefs'
import { resolveVendorReasoning } from '@/lib/vendorReasoning'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Field, Input, Textarea } from '@/components/ui/input'
import { RouteTargetCascader } from '@/components/ui/RouteTargetCascader'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogIcon,
  DialogTitle,
} from '@/components/ui/dialog'

export function CreateBotForGroupDialog({
  open,
  group,
  onOpenChange,
}: {
  open: boolean
  group: Group
  onOpenChange: (open: boolean) => void
}) {
  const { t } = useTranslation()
  const backends = useAppStore((s) => s.backends)
  const bots = useAppStore((s) => s.bots)
  const client = useAppStore((s) => s.client)
  const fallbackChains = useAppStore((s) => s.fallbackChains)
  const selectGroup = useAppStore((s) => s.selectGroup)
  const saveGroup = useAppStore((s) => s.saveGroup)
  const bootstrap = useAppStore((s) => s.bootstrap)

  const defaultBackend = backends[0]
  const defaultModelId = defaultBackend?.available_models[0] ?? 'default'
  const defaultSpec = resolveVendorReasoning(
    defaultBackend?.model_descriptors?.find((m) => m.id === defaultModelId) ?? { id: defaultModelId },
    defaultBackend?.backend_id,
    defaultBackend?.brand_key,
  )

  const [name, setName] = useState('')
  const [soul, setSoul] = useState('')
  const [backendId, setBackendId] = useState(defaultBackend?.backend_id ?? 'claude-code')
  const [modelId, setModelId] = useState(defaultModelId)
  const [effort, setEffort] = useState<string | null>(defaultSpec.defaultValue)
  const [submitting, setSubmitting] = useState(false)

  const handleClose = (next: boolean) => {
    if (!next && !submitting) {
      setName('')
      setSoul('')
      onOpenChange(false)
    } else if (next) {
      onOpenChange(true)
    }
  }

  const handleCreateAndJoin = async () => {
    if (submitting) return
    const trimmedName = name.trim() || t('bots.newBotDefaultName', { index: bots.length + 1 })
    setSubmitting(true)
    try {
      const slot: FallbackSlot = {
        backend_id: backendId,
        model_id: modelId,
        effort,
        permission_profile: 'standard_workspace',
        health: { kind: 'ready' },
      }
      // Create a dedicated fallback chain carrying native `FallbackSlot.effort` so shared chains are untouched.
      const chainRes = await client.command({
        op: 'upsert_fallback_chain',
        chain_id: null,
        name: `${trimmedName} Chain`,
        shared: false,
        slots: [slot],
      })
      const chainId =
        chainRes.op === 'fallback_chain_saved'
          ? chainRes.chain.chain_id
          : (fallbackChains[0]?.chain_id ?? 'chain-primary')

      const finalSoul =
        soul.trim() || `# ${trimmedName}\n\nDescribe this Bot's responsibilities and boundaries.`
      // Strictly valid protocol fields only (no unknown reasoning_effort key on `upsert_bot`).
      const botRes = await client.command({
        op: 'upsert_bot',
        bot_id: null,
        display_name: trimmedName,
        color_token: 'c5',
        soul_markdown: finalSoul,
        fallback_chain_id: chainId,
        tool_permissions: { kind: 'standard_workspace' },
      })
      if (botRes.op !== 'bot_saved') return

      setBotReasoningPref(botRes.bot.bot_id, { backendId, modelId, effort })
      await saveGroup(
        group.group_id,
        group.display_name,
        [...group.member_bot_ids, botRes.bot.bot_id],
        group.policy,
      )
      await bootstrap()
      selectGroup(group.group_id)
      setName('')
      setSoul('')
      onOpenChange(false)
    } finally {
      setSubmitting(false)
    }
  }

  return (
    <Dialog open={open} onOpenChange={handleClose}>
      <DialogContent
        busy={submitting}
        data-slot="create-bot-for-group-dialog"
        className="w-[min(480px,calc(100vw-32px))]"
      >
        <DialogHeader>
          <DialogIcon tone="mute">
            <BotIcon className="size-4" />
          </DialogIcon>
          <div className="min-w-0 flex-1">
            <DialogTitle>{t('bots.createGroupBotTitle')}</DialogTitle>
            <DialogDescription>{t('bots.createGroupBotDesc', { group: group.display_name })}</DialogDescription>
          </div>
          <IconButton label={t('common.close')} size="sm" onClick={() => handleClose(false)}>
            <X className="size-3.5" />
          </IconButton>
        </DialogHeader>

        <div className="flex flex-col gap-3">
          <Field label={t('bots.displayName')}>
            <Input
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder={t('bots.newBotDefaultName', { index: bots.length + 1 })}
              data-create-group-bot-name
            />
          </Field>
          <Field label={t('bots.primaryRouteLabel')}>
            <RouteTargetCascader
              variant="field"
              backends={backends}
              backendId={backendId}
              modelId={modelId}
              effort={effort}
              ariaLabel={t('bots.primaryRouteLabel')}
              triggerDataAttrs={{ 'data-create-group-bot-cascader': '' }}
              onChange={(next) => {
                setBackendId(next.backendId)
                setModelId(next.modelId)
                setEffort(next.effort)
              }}
            />
          </Field>
          <Field label={t('bots.soulLabel')}>
            <Textarea
              rows={3}
              value={soul}
              onChange={(e) => setSoul(e.target.value)}
              placeholder={t('bots.createGroupBotSoulPlaceholder')}
              data-create-group-bot-soul
            />
          </Field>
        </div>

        <DialogFooter>
          <Button size="sm" variant="default" disabled={submitting} onClick={() => handleClose(false)}>
            {t('common.cancel')}
          </Button>
          <Button
            size="sm"
            variant="ink"
            loading={submitting}
            data-create-group-bot-submit
            onClick={() => void handleCreateAndJoin()}
          >
            {t('bots.createGroupBotConfirm')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
