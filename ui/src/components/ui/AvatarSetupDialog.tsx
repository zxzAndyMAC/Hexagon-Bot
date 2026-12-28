// D31 + D39-3 + Wave 3.2A Avatar Setup Dialog for Single Bots & Collaborative Groups.
// Wires native `pick_avatar_image({})` -> `UploadAvatar`, `DeleteAvatar`, chunked `ReadAvatar` Blob URL cache,
// and AI Avatar Generation (`GenerateAvatar` with honest explicit guidance when `image_generation_route` is unset).
import { useEffect, useRef, useState } from 'react'
import { RotateCcw, Smile, Sparkles, Upload } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import type { AvatarTarget, Sha256Hex } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from './dialog'
import { Button } from './button'
import { Input } from './input'
import { SelectableOptionCard } from './SelectableOptionCard'
import { CURATED_AVATAR_EMOJIS, isEphemeralBlobUrl, normalizeAvatarEmoji } from '@/lib/customAvatars'
import { BotAvatarWithPresence, type CustomAvatarMeta } from './BotAvatarWithPresence'
import { GroupAvatar, type GroupAvatarMember } from './GroupAvatar'
import { toastError, toastOk } from '@/toast'

const MAX_AVATAR_BYTES = 2 * 1024 * 1024 // 2 MiB

export interface AvatarSetupDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  mode: 'bot' | 'group'
  entityId: string
  entityName: string
  colorToken?: string
  groupMembers?: GroupAvatarMember[]
  currentAvatar?: CustomAvatarMeta
  avatarHash?: Sha256Hex | null
  onSave: (next: CustomAvatarMeta | null) => void
}

export function AvatarSetupDialog({
  open,
  onOpenChange,
  mode,
  entityId,
  entityName,
  colorToken,
  groupMembers = [],
  currentAvatar,
  avatarHash = null,
  onSave,
}: AvatarSetupDialogProps) {
  const { t } = useTranslation()
  const fileRef = useRef<HTMLInputElement | null>(null)
  const clientMode = useAppStore((s) => s.client.mode)
  const appSettings = useAppStore((s) => s.appSettings)
  const avatarBusy = useAppStore((s) => s.avatarBusy)
  const avatarBlobUrlsByHash = useAppStore((s) => s.avatarBlobUrlsByHash)
  const loadAvatarUrl = useAppStore((s) => s.loadAvatarUrl)
  const pickAvatarImage = useAppStore((s) => s.pickAvatarImage)
  const uploadAvatar = useAppStore((s) => s.uploadAvatar)
  const deleteAvatar = useAppStore((s) => s.deleteAvatar)
  const generateAvatar = useAppStore((s) => s.generateAvatar)
  const openSettingsOnTab = useAppStore((s) => s.openSettingsOnTab)

  const cachedDaemonUrl = avatarHash ? avatarBlobUrlsByHash[avatarHash] : undefined
  const [dataUrl, setDataUrl] = useState<string | undefined>(currentAvatar?.dataUrl ?? cachedDaemonUrl)
  const [emoji, setEmoji] = useState<string | undefined>(normalizeAvatarEmoji(currentAvatar?.emoji))
  const [customEmojiDraft, setCustomEmojiDraft] = useState<string>(normalizeAvatarEmoji(currentAvatar?.emoji) ?? '')
  const [shape, setShape] = useState<'rounded' | 'circle'>(currentAvatar?.shape ?? 'rounded')
  const [zoom, setZoom] = useState<number>(currentAvatar?.zoom ?? 1)
  const [aiPrompt, setAiPrompt] = useState('')
  const [pendingReset, setPendingReset] = useState(false)
  const [hasDaemonBackedAvatar, setHasDaemonBackedAvatar] = useState(Boolean(avatarHash))
  const [syncedKey, setSyncedKey] = useState(
    `${open ? '1' : '0'}:${entityId}:${avatarHash ?? ''}:${currentAvatar?.emoji ?? ''}:${currentAvatar?.dataUrl ?? ''}`,
  )

  const nextSyncKey = `${open ? '1' : '0'}:${entityId}:${avatarHash ?? ''}:${currentAvatar?.emoji ?? ''}:${currentAvatar?.dataUrl ?? ''}`
  if (open && nextSyncKey !== syncedKey) {
    setSyncedKey(nextSyncKey)
    const nextEmoji = normalizeAvatarEmoji(currentAvatar?.emoji)
    setEmoji(nextEmoji)
    setCustomEmojiDraft(nextEmoji ?? '')
    setDataUrl(nextEmoji ? undefined : (currentAvatar?.dataUrl ?? cachedDaemonUrl))
    setShape(currentAvatar?.shape ?? 'rounded')
    setZoom(currentAvatar?.zoom ?? 1)
    setPendingReset(false)
    setHasDaemonBackedAvatar(Boolean(avatarHash))
  } else if (!open && nextSyncKey !== syncedKey) {
    setSyncedKey(nextSyncKey)
  }

  const target: AvatarTarget =
    mode === 'group' ? { kind: 'group', group_id: entityId } : { kind: 'bot', bot_id: entityId }
  const hasImageRoute = Boolean(appSettings.image_generation_route)

  useEffect(() => {
    if (open && avatarHash && !avatarBlobUrlsByHash[avatarHash]) {
      void loadAvatarUrl(avatarHash)
    }
  }, [open, avatarHash, avatarBlobUrlsByHash, loadAvatarUrl])

  const effectivePreviewUrl = pendingReset || emoji ? undefined : dataUrl ?? cachedDaemonUrl

  const handleSelectEmoji = (nextRaw: string) => {
    const normalized = normalizeAvatarEmoji(nextRaw)
    if (!normalized) return
    setEmoji(normalized)
    setCustomEmojiDraft(normalized)
    setDataUrl(undefined)
    if (avatarHash || hasDaemonBackedAvatar) {
      setPendingReset(true)
    }
  }

  const handleNativeUpload = async () => {
    const picked = await pickAvatarImage()
    if (!picked) return
    const spec = await uploadAvatar(target, picked.attachment_token, { x: 0, y: 0, size: 1 })
    if (spec) {
      setPendingReset(false)
      setEmoji(undefined)
      setCustomEmojiDraft('')
      setHasDaemonBackedAvatar(true)
      const url = await loadAvatarUrl(spec.hash)
      if (url) {
        setDataUrl(url)
      }
    }
  }

  const handleFileChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0]
    e.target.value = ''
    if (!file) return
    if (!file.type.startsWith('image/')) {
      toastError(t('avatar.invalidType'))
      return
    }
    if (file.size > MAX_AVATAR_BYTES) {
      toastError(t('avatar.tooLarge'))
      return
    }
    const reader = new FileReader()
    reader.onload = () => {
      if (typeof reader.result === 'string') {
        setPendingReset(false)
        setEmoji(undefined)
        setCustomEmojiDraft('')
        setDataUrl(reader.result)
      }
    }
    reader.readAsDataURL(file)
  }

  const handleGenerateAi = async () => {
    if (!hasImageRoute) return
    const spec = await generateAvatar(target, aiPrompt.trim() || `${entityName} minimal geometric avatar`)
    if (spec) {
      setPendingReset(false)
      setEmoji(undefined)
      setCustomEmojiDraft('')
      setHasDaemonBackedAvatar(true)
      const url = await loadAvatarUrl(spec.hash)
      if (url) {
        setDataUrl(url)
      }
    }
  }

  const handleApply = async () => {
    if (emoji) {
      if (pendingReset && (avatarHash || hasDaemonBackedAvatar)) {
        const deleted = await deleteAvatar(target)
        if (!deleted) return
        setHasDaemonBackedAvatar(false)
        setPendingReset(false)
      }
      onSave({ emoji, shape })
      toastOk(t('avatar.saved'))
      onOpenChange(false)
      return
    }
    if (pendingReset) {
      if (avatarHash || hasDaemonBackedAvatar) {
        const deleted = await deleteAvatar(target)
        if (!deleted) return
      }
      setHasDaemonBackedAvatar(false)
      setPendingReset(false)
      onSave(null)
      toastOk(t('avatar.saved'))
      onOpenChange(false)
      return
    }
    if (!effectivePreviewUrl) {
      onSave(null)
    } else if (isEphemeralBlobUrl(effectivePreviewUrl)) {
      // B2: NEVER store ephemeral `blob:` URLs in localStorage; persist durable crop prefs only.
      onSave({ shape, zoom })
    } else {
      onSave({ dataUrl: effectivePreviewUrl, shape, zoom })
    }
    toastOk(t('avatar.saved'))
    onOpenChange(false)
  }

  const handleReset = () => {
    // B2: Stage reset locally so Cancel keeps both daemon avatar & localStorage intact; delete runs only on Save.
    setPendingReset(true)
    setDataUrl(undefined)
    setEmoji(undefined)
    setCustomEmojiDraft('')
    setZoom(1)
    setShape('rounded')
  }

  const previewMeta: CustomAvatarMeta | undefined = emoji
    ? { emoji, shape }
    : effectivePreviewUrl
      ? { dataUrl: effectivePreviewUrl, shape, zoom }
      : undefined

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent data-slot="avatar-setup-dialog" className="w-[min(480px,calc(100vw-32px))]">
        <DialogHeader>
          <div className="min-w-0 flex-1">
            <DialogTitle>{mode === 'group' ? t('avatar.groupTitle') : t('avatar.botTitle')}</DialogTitle>
            <DialogDescription>{t('avatar.subtitle')}</DialogDescription>
          </div>
        </DialogHeader>

        <div className="flex flex-col items-center gap-4 py-2">
          {mode === 'group' ? (
            <GroupAvatar
              name={entityName}
              members={groupMembers}
              customAvatar={previewMeta}
              variant="preview"
              cutoutBg="surface"
              showStatusDot={false}
            />
          ) : (
            <BotAvatarWithPresence
              id={entityId}
              name={entityName}
              colorToken={colorToken}
              customAvatar={previewMeta}
              variant="detail"
              cutoutBg="surface"
              status="idle"
            />
          )}

          <input
            ref={fileRef}
            type="file"
            accept="image/png,image/jpeg,image/webp,image/gif,image/svg+xml"
            className="hidden"
            onChange={handleFileChange}
          />

          <div className="flex flex-wrap items-center justify-center gap-2">
            <Button
              size="sm"
              variant="default"
              loading={avatarBusy}
              data-avatar-upload-btn
              onClick={() => {
                if (clientMode === 'tauri') {
                  void handleNativeUpload()
                } else {
                  fileRef.current?.click()
                }
              }}
            >
              <Upload className="size-3.5" />
              {t('avatar.uploadBtn')}
            </Button>
            {(emoji || effectivePreviewUrl || (!pendingReset && (avatarHash || hasDaemonBackedAvatar))) && (
              <Button size="sm" variant="ghost" data-avatar-reset-btn onClick={handleReset}>
                <RotateCcw className="size-3.5" />
                {mode === 'group' ? t('avatar.resetMosaic') : t('avatar.resetDefault')}
              </Button>
            )}
          </div>

          {/* Emoji Picker Grid (28 curated + custom single-grapheme input · INV-V44-11) */}
          <div
            data-slot="avatar-emoji-section"
            className="w-full rounded-[var(--r-card)] bg-inset p-3 shadow-[inset_0_0_0_1px_var(--line-soft)]"
          >
            <div className="mb-2 flex items-center justify-between gap-2">
              <div className="flex items-center gap-1.5 text-[12px] font-medium text-ink">
                <Smile className="size-3.5 text-ink-2" />
                <span>{t('avatar.emojiPickerTitle')}</span>
              </div>
              <div className="flex items-center gap-1.5">
                <Input
                  value={customEmojiDraft}
                  onChange={(e) => {
                    const raw = e.target.value
                    setCustomEmojiDraft(raw)
                    const norm = normalizeAvatarEmoji(raw)
                    if (norm) handleSelectEmoji(norm)
                  }}
                  placeholder={t('avatar.emojiCustomPlaceholder')}
                  aria-label={t('avatar.emojiCustomPlaceholder')}
                  data-avatar-emoji-input
                  className="h-6 w-24 text-center text-[12px]"
                />
              </div>
            </div>
            <div
              role="listbox"
              aria-label={t('avatar.emojiPickerTitle')}
              data-slot="avatar-emoji-grid"
              className="grid grid-cols-7 gap-1"
            >
              {CURATED_AVATAR_EMOJIS.map((em) => {
                const selected = emoji === em
                return (
                  <button
                    key={em}
                    type="button"
                    role="option"
                    aria-selected={selected}
                    data-avatar-emoji-option={em}
                    onClick={() => handleSelectEmoji(em)}
                    className={[
                      'hx-focus flex h-8 cursor-pointer items-center justify-center rounded-[var(--r-sm)] text-[17px] transition-colors',
                      selected
                        ? 'bg-accent-tint ring-2 ring-[var(--accent)]'
                        : 'bg-surface hover:bg-hover',
                    ].join(' ')}
                  >
                    {em}
                  </button>
                )
              })}
            </div>
          </div>

          {/* Dedicated AI Avatar Generation (Fail-Closed when image_generation_route is unset) */}
          <div
            data-slot="avatar-ai-gen-section"
            className="w-full rounded-[var(--r-card)] bg-inset p-3 shadow-[inset_0_0_0_1px_var(--line-soft)]"
          >
            <div className="mb-1.5 flex items-center gap-1.5 text-[12px] font-medium text-ink">
              <Sparkles className="size-3.5 text-ink-2" />
              <span>{t('avatar.aiGenerateTitle')}</span>
            </div>
            {hasImageRoute ? (
              <div className="flex items-center gap-2">
                <Input
                  value={aiPrompt}
                  onChange={(e) => setAiPrompt(e.target.value)}
                  placeholder={t('avatar.aiPromptPlaceholder')}
                  aria-label={t('avatar.aiPromptPlaceholder')}
                  data-avatar-ai-prompt
                  className="h-7 flex-1 text-[12px]"
                />
                <Button
                  size="xs"
                  variant="default"
                  loading={avatarBusy}
                  data-avatar-ai-generate-btn
                  onClick={() => void handleGenerateAi()}
                >
                  {t('avatar.aiGenerateBtn')}
                </Button>
              </div>
            ) : (
              <div className="flex flex-wrap items-center justify-between gap-2 text-[11.5px] text-ink-3" data-avatar-ai-unconfigured>
                <span>{t('avatar.aiRouteUnconfiguredHint')}</span>
                <Button
                  size="xs"
                  variant="ghost"
                  onClick={() => {
                    onOpenChange(false)
                    openSettingsOnTab('providers')
                  }}
                >
                  {t('avatar.configureImageRouteBtn')}
                </Button>
              </div>
            )}
          </div>

          {effectivePreviewUrl && (
            <div className="w-full space-y-3 rounded-[var(--r-card)] bg-inset p-3">
              <div className="flex items-center justify-between gap-3 text-[12px]">
                <span className="text-ink-2">{t('avatar.zoomLabel')}</span>
                <input
                  type="range"
                  min={1}
                  max={2}
                  step={0.05}
                  value={zoom}
                  onChange={(e) => setZoom(Number(e.target.value))}
                  className="w-40 accent-[var(--accent-strong)]"
                />
                <span className="w-10 text-right font-mono text-[11px] text-ink-3 tabular-nums">
                  {Math.round(zoom * 100)}%
                </span>
              </div>

              <div className="grid grid-cols-2 gap-2">
                <SelectableOptionCard
                  compact
                  selected={shape === 'rounded'}
                  onClick={() => setShape('rounded')}
                  title={t('avatar.shapeRounded')}
                />
                <SelectableOptionCard
                  compact
                  selected={shape === 'circle'}
                  onClick={() => setShape('circle')}
                  title={t('avatar.shapeCircle')}
                />
              </div>
            </div>
          )}
        </div>

        <DialogFooter>
          <Button variant="ghost" size="sm" data-avatar-cancel-btn onClick={() => onOpenChange(false)}>
            {t('common.cancel')}
          </Button>
          <Button variant="primary" size="sm" data-avatar-save-btn onClick={() => void handleApply()}>
            {t('common.save')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
