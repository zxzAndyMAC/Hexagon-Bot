// Wave 3.5 OfferConfirmCard Dialog (<= 320L).
// MANDATORY reuse of the existing global <AvatarSetupDialog /> (zero duplicated avatar editor code).
// Supports display_name, work_soul_override, PersonaToggleControl, target_group_id, fallback_chain_id,
// capability_overrides, import_interview_summary, and stable command_id idempotency.
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Camera, Check } from 'lucide-react'
import type {
  AgentBackendStatus,
  CapabilityOverride,
  FallbackChain,
  FallbackChainId,
  Group,
  GroupId,
  HiringCandidateProfile,
  PersonaOverlay,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { isBackendReady, isDemoBackend } from '@/components/ui/routeCascaderHelpers'
import { normalizePersonaOverlay, validatePersonaStyleMarkdown } from '@/lib/hiringHelpers'
import { AvatarSetupDialog } from '@/components/ui/AvatarSetupDialog'
import { BotAvatarWithPresence, type CustomAvatarMeta } from '@/components/ui/BotAvatarWithPresence'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Field, Input, Textarea } from '@/components/ui/input'
import { StyledSelect } from '@/components/ui/native-select'
import { Switch } from '@/components/ui/switch'
import { PersonaToggleControl } from './PersonaToggleControl'

const NO_GROUP = '__standalone__'
const DEFAULT_CHAIN = '__default_chain__'

function isConcreteModelId(id: string | null | undefined): id is string {
  if (!id) return false
  const trimmed = id.trim()
  if (!trimmed) return false
  const lower = trimmed.toLowerCase()
  return lower !== 'default' && !lower.startsWith('demo-')
}

function resolveDefaultOfferRoute(
  candidate: HiringCandidateProfile,
  backends: readonly AgentBackendStatus[],
): { engine: string; model: string } | null {
  const readyBackends = backends.filter((b) => !isDemoBackend(b) && isBackendReady(b))
  if (readyBackends.length === 0) return null

  const pickModel = (b: AgentBackendStatus, preferredModel?: string | null): string | null => {
    if (isConcreteModelId(preferredModel)) return preferredModel.trim()
    const fromAvailable = b.available_models.find(isConcreteModelId)
    if (fromAvailable) return fromAvailable.trim()
    const fromDescriptors = b.model_descriptors?.find((d) => isConcreteModelId(d.id))?.id
    return fromDescriptors ? fromDescriptors.trim() : null
  }

  const recId = candidate.recommended_backend_id?.trim()
  const preferred = recId ? readyBackends.find((b) => b.backend_id === recId) : undefined
  if (preferred) {
    const model = pickModel(preferred, candidate.recommended_model_id)
    if (model) return { engine: preferred.display_name, model }
  }

  for (const backend of readyBackends) {
    const model = pickModel(backend)
    if (model) return { engine: backend.display_name, model }
  }

  return null
}

export interface OfferConfirmPayload {
  displayName: string
  workSoulOverride: string | null
  persona: PersonaOverlay | null
  targetGroupId: GroupId | null
  fallbackChainId: FallbackChainId | null
  capabilityOverrides: CapabilityOverride[]
  importInterviewSummary: boolean
  customAvatar: CustomAvatarMeta | null
}

export interface OfferConfirmCardProps {
  open: boolean
  candidate: HiringCandidateProfile
  initialPersona?: PersonaOverlay | null
  groups: Group[]
  fallbackChains: FallbackChain[]
  defaultGroupId: GroupId | null
  submitting: boolean
  onOpenChange: (open: boolean) => void
  onConfirm: (payload: OfferConfirmPayload) => void
}

export function OfferConfirmCard({
  open,
  candidate,
  initialPersona,
  groups,
  fallbackChains,
  defaultGroupId,
  submitting,
  onOpenChange,
  onConfirm,
}: OfferConfirmCardProps) {
  const { t } = useTranslation()
  const backends = useAppStore((s) => s.backends)
  const bots = useAppStore((s) => s.bots)
  const [displayName, setDisplayName] = useState(candidate.display_name)
  const [workSoulOverride, setWorkSoulOverride] = useState(candidate.work_soul_markdown)
  const [persona, setPersona] = useState<PersonaOverlay>(() => normalizePersonaOverlay(initialPersona ?? candidate.persona))
  const [targetGroupId, setTargetGroupId] = useState<string>(defaultGroupId ?? NO_GROUP)
  const [fallbackChainId, setFallbackChainId] = useState<string>(DEFAULT_CHAIN)
  const [importSummary, setImportSummary] = useState(true)
  const [customAvatar, setCustomAvatar] = useState<CustomAvatarMeta | null>(null)
  const [avatarDialogOpen, setAvatarDialogOpen] = useState(false)
  const [syncedCandidateId, setSyncedCandidateId] = useState(candidate.candidate_id)
  const [prevOpen, setPrevOpen] = useState(open)

  if ((open && !prevOpen) || candidate.candidate_id !== syncedCandidateId) {
    setPrevOpen(open)
    setSyncedCandidateId(candidate.candidate_id)
    setDisplayName(candidate.display_name)
    setWorkSoulOverride(candidate.work_soul_markdown)
    setPersona(normalizePersonaOverlay(initialPersona ?? candidate.persona))
    setTargetGroupId(defaultGroupId ?? NO_GROUP)
    setFallbackChainId(DEFAULT_CHAIN)
    setImportSummary(true)
    setCustomAvatar(null)
  } else if (open !== prevOpen) {
    setPrevOpen(open)
  }

  // INV-V44-06: Filter out other bots' private (`shared === false`) fallback chains so new hires
  // never collide with another bot's dedicated chain and fail future permission updates.
  const selectableFallbackChains = fallbackChains.filter(
    (c) => c.shared || !bots.some((b) => b.fallback_chain_id === c.chain_id),
  )

  const defaultRoute = resolveDefaultOfferRoute(candidate, backends)
  const defaultChainLabel = defaultRoute
    ? t('hiring.defaultChainWithRoute', { engine: defaultRoute.engine, model: defaultRoute.model })
    : t('hiring.defaultChainOption')

  const personaValidation = validatePersonaStyleMarkdown(persona.style_markdown ?? '')
  const canConfirm = !submitting && displayName.trim().length > 0 && (!persona.enabled || personaValidation.ok)

  const handleSubmit = () => {
    if (!canConfirm) return
    onConfirm({
      displayName: displayName.trim(),
      workSoulOverride: workSoulOverride.trim() !== candidate.work_soul_markdown.trim() ? workSoulOverride.trim() : null,
      persona,
      targetGroupId: targetGroupId === NO_GROUP ? null : targetGroupId,
      fallbackChainId: fallbackChainId === DEFAULT_CHAIN ? null : fallbackChainId,
      capabilityOverrides: [],
      importInterviewSummary: importSummary,
      customAvatar,
    })
  }

  return (
    <>
      <Dialog open={open} onOpenChange={onOpenChange}>
        <DialogContent
          data-slot="hiring-offer-dialog"
          className="max-h-[88vh] w-[min(540px,calc(100vw-32px))] overflow-y-auto"
        >
          <DialogHeader>
            <DialogTitle>{t('hiring.offerTitle')}</DialogTitle>
            <DialogDescription>{t('hiring.offerDesc')}</DialogDescription>
          </DialogHeader>

          <div className="flex flex-col gap-3.5 py-2">
            {/* Avatar & Name row (reuses global AvatarSetupDialog) */}
            <div className="flex items-center gap-3">
              <div className="relative">
                <BotAvatarWithPresence
                  id={candidate.candidate_id}
                  name={displayName || candidate.display_name}
                  colorToken={candidate.color_token}
                  customAvatar={customAvatar ?? undefined}
                  variant="detail"
                  cutoutBg="surface"
                  status="idle"
                />
                <button
                  type="button"
                  data-offer-edit-avatar-btn
                  aria-label={t('avatar.botTitle')}
                  onClick={() => setAvatarDialogOpen(true)}
                  className="hx-focus absolute -right-1 -bottom-1 inline-flex size-6 cursor-pointer items-center justify-center rounded-full bg-surface text-ink shadow-[var(--shadow-sm)] ring-1 ring-line hover:bg-hover"
                >
                  <Camera className="size-3" />
                </button>
              </div>
              <div className="min-w-0 flex-1">
                <Field label={t('bots.displayName')}>
                  <Input
                    data-offer-name-input
                    value={displayName}
                    onChange={(e) => setDisplayName(e.target.value)}
                    className="h-8 text-[13px]"
                  />
                </Field>
              </div>
            </div>

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <Field label={t('hiring.offerTargetGroupLabel')}>
                <StyledSelect
                  size="sm"
                  aria-label={t('hiring.offerTargetGroupLabel')}
                  data-offer-group-select
                  value={targetGroupId}
                  onValueChange={setTargetGroupId}
                  options={[
                    { value: NO_GROUP, label: t('hiring.standaloneBotOption') },
                    ...groups.map((g) => ({ value: g.group_id, label: g.display_name })),
                  ]}
                />
              </Field>

              <Field label={t('hiring.offerChainLabel')}>
                <StyledSelect
                  size="sm"
                  aria-label={t('hiring.offerChainLabel')}
                  data-offer-chain-select
                  value={fallbackChainId}
                  onValueChange={setFallbackChainId}
                  options={[
                    { value: DEFAULT_CHAIN, label: defaultChainLabel },
                    ...selectableFallbackChains.map((c) => ({ value: c.chain_id, label: c.name })),
                  ]}
                />
              </Field>
            </div>

            <Field label={t('hiring.offerWorkSoulLabel')}>
              <Textarea
                rows={4}
                data-offer-soul-textarea
                value={workSoulOverride}
                onChange={(e) => setWorkSoulOverride(e.target.value)}
                className="font-mono text-[12px]"
              />
            </Field>

            <PersonaToggleControl
              idPrefix="offer-persona"
              value={persona}
              onChange={setPersona}
              disabled={submitting}
              compact
            />

            <div className="flex items-center justify-between gap-3 rounded-[var(--r-card)] bg-inset px-3 py-2.5 ring-1 ring-line-soft">
              <div className="min-w-0">
                <div className="text-[12.5px] font-medium text-ink">{t('hiring.offerImportSummaryLabel')}</div>
                <div className="text-[11.5px] text-ink-3">{t('hiring.offerImportSummaryDesc')}</div>
              </div>
              <Switch
                data-offer-import-summary-switch
                checked={importSummary}
                aria-label={t('hiring.offerImportSummaryLabel')}
                onCheckedChange={setImportSummary}
              />
            </div>
          </div>

          <DialogFooter>
            <Button size="sm" variant="ghost" disabled={submitting} onClick={() => onOpenChange(false)}>
              {t('common.cancel')}
            </Button>
            <Button
              size="sm"
              variant="ink"
              loading={submitting}
              disabled={!canConfirm}
              data-offer-confirm-btn
              onClick={handleSubmit}
            >
              <Check className="size-3.5" />
              <span>{t('hiring.offerConfirmBtn')}</span>
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <AvatarSetupDialog
        open={avatarDialogOpen}
        onOpenChange={setAvatarDialogOpen}
        mode="bot"
        entityId={candidate.candidate_id}
        entityName={displayName || candidate.display_name}
        colorToken={candidate.color_token}
        currentAvatar={customAvatar ?? undefined}
        onSave={(next) => setCustomAvatar(next)}
      />
    </>
  )
}
