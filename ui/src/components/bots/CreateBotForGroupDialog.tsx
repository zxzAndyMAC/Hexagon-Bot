// D47-4 "+ Create Bot & Add to Group" Radix Dialog reusing shared RouteTargetCascader.
// Fail-closed: derives live backend/model/effort, guards mount & client identity, catches errors via
// normalizeProtocolError, never falls back to fallbackChains[0], and never sends unknown wire keys.
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Bot as BotIcon, X } from 'lucide-react'
import type { FallbackSlot, Group } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { setBotReasoningPref } from '@/lib/botReasoningPrefs'
import { resolveWireSlotEffort } from '@/lib/fallbackSlotHelpers'
import { normalizeReasoningEffort, resolveVendorReasoning } from '@/lib/vendorReasoning'
import { normalizeProtocolError } from '@/transport'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Field, Input, Textarea } from '@/components/ui/input'
import { RouteTargetCascader } from '@/components/ui/RouteTargetCascader'
import { VoiceDictationControl } from '@/components/voice/VoiceDictationControl'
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
  const selectGroup = useAppStore((s) => s.selectGroup)
  const saveGroup = useAppStore((s) => s.saveGroup)
  const bootstrap = useAppStore((s) => s.bootstrap)
  const pushToast = useAppStore((s) => s.pushToast)

  const mountedRef = useRef(true)
  useEffect(() => {
    mountedRef.current = true
    return () => {
      mountedRef.current = false
    }
  }, [])

  const defaultRoute = useMemo(() => {
    const b = backends[0]
    const bId = b?.backend_id ?? 'claude-code'
    const mId = b?.available_models[0] ?? 'default'
    const desc = b?.model_descriptors?.find((m) => m.id === mId) ?? { id: mId }
    const spec = resolveVendorReasoning(desc, bId, b?.brand_key)
    return { backendId: bId, modelId: mId, effort: spec.defaultValue }
  }, [backends])

  const [name, setName] = useState('')
  const [soul, setSoul] = useState('')
  const soulRef = useRef<HTMLTextAreaElement | null>(null)
  const [backendId, setBackendId] = useState(defaultRoute.backendId)
  const [modelId, setModelId] = useState(defaultRoute.modelId)
  const [effort, setEffort] = useState<string | null>(defaultRoute.effort)
  const [submitting, setSubmitting] = useState(false)
  const [prevOpen, setPrevOpen] = useState(open)

  if (open !== prevOpen) {
    setPrevOpen(open)
    setName('')
    setSoul('')
    setBackendId(defaultRoute.backendId)
    setModelId(defaultRoute.modelId)
    setEffort(defaultRoute.effort)
    setSubmitting(false)
  }

  const selectedBackend = useMemo(
    () => backends.find((b) => b.backend_id === backendId) ?? backends[0] ?? null,
    [backends, backendId],
  )
  const availableModels = useMemo(
    () => (selectedBackend && selectedBackend.available_models.length > 0 ? selectedBackend.available_models : ['default']),
    [selectedBackend],
  )
  const effectiveBackendId = selectedBackend?.backend_id ?? backendId
  const effectiveModelId = availableModels.includes(modelId) ? modelId : availableModels[0]
  const effectiveSpec = useMemo(() => {
    const desc = selectedBackend?.model_descriptors?.find((m) => m.id === effectiveModelId) ?? { id: effectiveModelId }
    return resolveVendorReasoning(desc, effectiveBackendId, selectedBackend?.brand_key)
  }, [selectedBackend, effectiveModelId, effectiveBackendId])
  const effectiveEffort = effectiveSpec.supported ? normalizeReasoningEffort(effectiveSpec, effort) : null

  const resetForm = () => {
    setName('')
    setSoul('')
    setBackendId(defaultRoute.backendId)
    setModelId(defaultRoute.modelId)
    setEffort(defaultRoute.effort)
    setSubmitting(false)
  }

  const handleClose = (next: boolean) => {
    if (!next && !submitting) {
      resetForm()
      onOpenChange(false)
    } else if (next) {
      onOpenChange(true)
    }
  }

  const handleCreateAndJoin = async () => {
    if (submitting) return
    const client = useAppStore.getState().client
    const trimmedName = name.trim() || t('bots.newBotDefaultName', { index: bots.length + 1 })
    setSubmitting(true)
    try {
      const slot: FallbackSlot = {
        backend_id: effectiveBackendId,
        model_id: effectiveModelId,
        effort: resolveWireSlotEffort(client.mode, backends, effectiveBackendId, effectiveModelId, effectiveEffort),
        permission_profile: 'standard_workspace',
        health: { kind: 'ready' },
      }
      // Fail-closed: MUST create dedicated fallback chain; NEVER fall back to fallbackChains[0].
      const chainRes = await client.command({
        op: 'upsert_fallback_chain',
        chain_id: null,
        name: `${trimmedName} Chain`,
        shared: false,
        slots: [slot],
      })
      if (useAppStore.getState().client !== client) return
      if (chainRes.op !== 'fallback_chain_saved') {
        throw new Error('Failed to create dedicated fallback chain')
      }

      const finalSoul = soul.trim() || `# ${trimmedName}\n\nDescribe this Bot's responsibilities and boundaries.`
      // Strictly valid protocol fields only (zero unknown keys on `upsert_bot`).
      const botRes = await client.command({
        op: 'upsert_bot',
        bot_id: null,
        display_name: trimmedName,
        color_token: 'c5',
        soul_markdown: finalSoul,
        fallback_chain_id: chainRes.chain.chain_id,
        tool_permissions: { kind: 'standard_workspace' },
      })
      if (useAppStore.getState().client !== client) return
      if (botRes.op !== 'bot_saved') {
        throw new Error('Failed to create bot')
      }

      await saveGroup(
        group.group_id,
        group.display_name,
        [...group.member_bot_ids, botRes.bot.bot_id],
        group.policy,
      )
      if (useAppStore.getState().client !== client) return
      const updatedGroup = useAppStore.getState().groups.find((g) => g.group_id === group.group_id)
      if (!updatedGroup || !updatedGroup.member_bot_ids.includes(botRes.bot.bot_id)) {
        return
      }

      setBotReasoningPref(botRes.bot.bot_id, {
        backendId: effectiveBackendId,
        modelId: effectiveModelId,
        effort: effectiveEffort,
      })
      await bootstrap()
      if (useAppStore.getState().client !== client) return
      selectGroup(group.group_id)
      if (mountedRef.current) {
        resetForm()
        onOpenChange(false)
      }
    } catch (err) {
      if (useAppStore.getState().client === client) {
        const pe = normalizeProtocolError(err)
        if (pe.code !== 'user_cancelled') {
          pushToast({ tone: 'err', text: pe.message, code: pe.code })
        }
      }
    } finally {
      if (mountedRef.current) {
        setSubmitting(false)
      }
    }
  }

  return (
    <Dialog open={open} onOpenChange={handleClose}>
      <DialogContent busy={submitting} data-slot="create-bot-for-group-dialog" className="w-[min(480px,calc(100vw-32px))]">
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
              backendId={effectiveBackendId}
              modelId={effectiveModelId}
              effort={effectiveEffort}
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
            <div className="relative">
              <Textarea
                ref={soulRef}
                rows={3}
                value={soul}
                onChange={(e) => setSoul(e.target.value)}
                placeholder={t('bots.createGroupBotSoulPlaceholder')}
                data-create-group-bot-soul
                className="pb-8"
              />
              <VoiceDictationControl
                id={`create-group-bot-soul-${group.group_id}`}
                variant="compact-inline"
                value={soul}
                onChange={setSoul}
                inputRef={soulRef}
              />
            </div>
          </Field>
        </div>

        <DialogFooter>
          <Button size="sm" variant="default" disabled={submitting} onClick={() => handleClose(false)}>
            {t('common.cancel')}
          </Button>
          <Button size="sm" variant="ink" loading={submitting} data-create-group-bot-submit onClick={() => void handleCreateAndJoin()}>
            {t('bots.createGroupBotConfirm')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
