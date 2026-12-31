// Wave 3.5 Hiring Stage 1: Drafting single-box launch view (<= 210L).
// Covers Boundary #1 (no ready engine), Boundary #2 (0 local projects pill + add project),
// and Boundary #3 (projects exist -> StyledSelect default "Interview without project").
import { useRef } from 'react'
import { useTranslation } from 'react-i18next'
import { AlertTriangle, ArrowRight, FolderGit2, Plus, Sparkles, UserPlus } from 'lucide-react'
import type { Group } from '@hexagon/protocol-ts'
import { isComposingEvent } from '@/keymap'
import { Button } from '@/components/ui/button'
import { StyledSelect } from '@/components/ui/native-select'
import { PixelGrid } from '@/components/ui/spinner'
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip'
import { VoiceDictationControl } from '@/components/voice/VoiceDictationControl'

export const HIRING_NO_PROJECT = '__no_project__'
export const HIRING_STANDALONE_BOT = '__standalone__'

const STARTER_KEYS = [
  'hiring.starterFrontend',
  'hiring.starterSecurity',
  'hiring.starterQa',
] as const

export interface HiringDraftStageProps {
  hasReadyEngine: boolean
  isNativeCliOnly?: boolean
  onOpenProvidersSettings?: () => void
  workspaceOptions: { value: string; label: string }[]
  groups: Group[]
  roleIntent: string
  selectedWorkspaceId: string
  selectedGroupId: string
  submitting: boolean
  onRoleIntentChange: (next: string) => void
  onWorkspaceChange: (next: string) => void
  onGroupChange: (next: string) => void
  onGoToEngines: () => void
  onAddProject: () => void
  onStart: () => void
}

export function HiringDraftStage({
  hasReadyEngine,
  isNativeCliOnly = false,
  onOpenProvidersSettings,
  workspaceOptions,
  groups,
  roleIntent,
  selectedWorkspaceId,
  selectedGroupId,
  submitting,
  onRoleIntentChange,
  onWorkspaceChange,
  onGroupChange,
  onGoToEngines,
  onAddProject,
  onStart,
}: HiringDraftStageProps) {
  const { t } = useTranslation()
  const intentRef = useRef<HTMLTextAreaElement | null>(null)
  const hasProjects = workspaceOptions.length > 0

  return (
    <div className="flex flex-1 flex-col items-center justify-center overflow-y-auto px-6 py-8">
      <div className="flex w-full max-w-[600px] flex-col gap-4">
        {/* Boundary #1: No ready engine */}
        {!hasReadyEngine && (
          <div
            role="status"
            data-slot="hiring-no-engine-banner"
            className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-card)] border-l-2 border-l-[var(--orange)] bg-surface p-3.5 shadow-[var(--shadow-card)] ring-1 ring-line-soft"
          >
            <div className="flex min-w-0 items-start gap-2">
              <AlertTriangle className="mt-0.5 size-4 shrink-0 text-orange-ink" aria-hidden="true" />
              <div className="min-w-0">
                <div className="text-[13px] font-medium text-ink">{t('hiring.noEngineTitle')}</div>
                <p className="text-[11.5px] text-ink-3">{t('hiring.noEngineDesc')}</p>
              </div>
            </div>
            <Button size="xs" variant="ink" data-hiring-goto-engines-btn onClick={onGoToEngines}>
              <span>{t('hiring.goToEnginesBtn')}</span>
              <ArrowRight className="size-3" />
            </Button>
          </div>
        )}

        {/* V413 §12E (INV-V413-SEC12E-02): Gentle upfront notice when only local native CLIs are ready */}
        {hasReadyEngine && isNativeCliOnly && (
          <div
            role="note"
            data-slot="hiring-native-cli-only-notice"
            className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-card)] border-l-2 border-l-[var(--orange)] bg-inset px-3.5 py-2.5 text-[12px] text-ink ring-1 ring-line-soft"
          >
            <div className="min-w-0 flex-1">
              <div className="font-medium text-ink">{t('hiring.nativeCliOnlyNoticeTitle')}</div>
              <p className="mt-0.5 text-[11.5px] text-ink-2">{t('hiring.nativeCliOnlyNoticeDesc')}</p>
            </div>
            {onOpenProvidersSettings && (
              <Button
                size="xs"
                variant="default"
                data-hiring-configure-provider-btn
                onClick={onOpenProvidersSettings}
              >
                {t('hiring.configureHttpProviderBtn')}
              </Button>
            )}
          </div>
        )}

        <div className="flex items-center gap-2">
          <UserPlus className="size-5 text-ink-2" aria-hidden="true" />
          <div>
            <h1 className="text-[17px] font-semibold tracking-[-0.02em] text-ink">{t('hiring.draftTitle')}</h1>
            <p className="text-[12.5px] text-ink-2">{t('hiring.draftSubtitle')}</p>
          </div>
        </div>

        <div className="flex flex-col gap-2.5 rounded-[var(--r-card)] bg-surface p-3.5 shadow-[var(--shadow-card)] ring-1 ring-line">
          <textarea
            ref={intentRef}
            rows={3}
            data-hiring-role-intent-input
            disabled={submitting}
            aria-busy={submitting || undefined}
            value={roleIntent}
            onChange={(e) => onRoleIntentChange(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.shiftKey && !isComposingEvent(e)) {
                e.preventDefault()
                if (!submitting) onStart()
              }
            }}
            placeholder={t('hiring.draftPlaceholder')}
            aria-label={t('hiring.draftPlaceholder')}
            className="w-full resize-none border-0 bg-transparent text-[14px] leading-relaxed text-ink outline-none placeholder:text-ink-3 disabled:cursor-default disabled:opacity-60"
          />
          <VoiceDictationControl
            id="hiring-draft-intent"
            variant="inline-bar"
            slot="bar"
            value={roleIntent}
            onChange={onRoleIntentChange}
            inputRef={intentRef}
            disabled={submitting}
          />

          <div className="flex flex-wrap items-center gap-1.5">
            {STARTER_KEYS.map((key) => (
              <button
                key={key}
                type="button"
                disabled={submitting}
                data-hiring-starter-chip={key}
                onClick={() => {
                  if (!submitting) onRoleIntentChange(t(key))
                }}
                className="hx-focus inline-flex h-6 cursor-pointer items-center gap-1 rounded-full bg-inset px-2.5 text-[11.5px] text-ink-2 ring-1 ring-line-soft hover:bg-hover hover:text-ink disabled:cursor-default disabled:opacity-45 disabled:hover:bg-inset disabled:hover:text-ink-2"
              >
                <Sparkles className="size-3 text-ink-3" />
                <span className="truncate">{t(key)}</span>
              </button>
            ))}
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line-soft/70 pt-2.5">
            <div className="flex flex-wrap items-center gap-2">
              {hasProjects ? (
                <div className="w-[190px]">
                  <StyledSelect
                    size="xs"
                    disabled={submitting}
                    aria-label={t('hiring.projectSelectLabel')}
                    data-hiring-project-select
                    value={selectedWorkspaceId}
                    onValueChange={onWorkspaceChange}
                    options={[
                      { value: HIRING_NO_PROJECT, label: t('hiring.noProjectDirectOption') },
                      ...workspaceOptions,
                    ]}
                  />
                </div>
              ) : (
                <div className="flex items-center gap-1.5" data-slot="hiring-zero-projects-pill">
                  <span className="inline-flex h-7 items-center gap-1 rounded-[var(--r-sm)] bg-inset px-2 text-[11.5px] text-ink-2 ring-1 ring-line-soft">
                    <FolderGit2 className="size-3 text-ink-3" />
                    <span>{t('hiring.zeroProjectsPill')}</span>
                  </span>
                  <Button size="xs" variant="ghost" disabled={submitting} data-hiring-add-project-btn onClick={onAddProject}>
                    <Plus className="size-3" />
                    <span>{t('hiring.addProjectBtn')}</span>
                  </Button>
                </div>
              )}

              <div className="w-[165px]">
                <StyledSelect
                  size="xs"
                  disabled={submitting}
                  aria-label={t('hiring.groupSelectLabel')}
                  data-hiring-group-select
                  value={selectedGroupId}
                  onValueChange={onGroupChange}
                  options={[
                    { value: HIRING_STANDALONE_BOT, label: t('hiring.standaloneBotOption') },
                    ...groups.map((g) => ({ value: g.group_id, label: g.display_name })),
                  ]}
                />
              </div>
            </div>

            <div className="flex items-center gap-1.5">
              <VoiceDictationControl
                id="hiring-draft-intent"
                variant="inline-bar"
                slot="trigger"
                value={roleIntent}
                onChange={onRoleIntentChange}
                inputRef={intentRef}
                disabled={submitting}
              />
              <Tooltip>
                <TooltipTrigger asChild>
                  <Button
                    size="sm"
                    variant="ink"
                    loading={submitting}
                    data-hiring-start-btn
                    aria-disabled={submitting || !hasReadyEngine || !roleIntent.trim() ? 'true' : undefined}
                    className={!hasReadyEngine ? 'opacity-50' : ''}
                    onClick={onStart}
                  >
                    {submitting ? t('hiring.findingCandidateBtn') : t('hiring.findCandidateBtn')}
                  </Button>
                </TooltipTrigger>
                {!hasReadyEngine && <TooltipContent>{t('hiring.noEngineTitle')}</TooltipContent>}
              </Tooltip>
            </div>
          </div>

          {submitting && (
            <div
              role="status"
              aria-live="polite"
              data-slot="hiring-submitting-banner"
              className="flex items-center gap-2.5 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink-2 ring-1 ring-line-soft"
            >
              <PixelGrid />
              <div className="min-w-0 flex-1">
                <div className="font-medium text-ink">{t('hiring.submittingBannerTitle')}</div>
                <p className="text-[11.5px] text-ink-3">{t('hiring.submittingBannerDesc')}</p>
              </div>
            </div>
          )}
        </div>
      </div>
    </div>
  )
}
