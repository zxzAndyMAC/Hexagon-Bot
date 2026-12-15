// D31 + D39-3 Avatar Setup Dialog for both Single Bots and Collaborative Groups.
// Enforces <= 2 MB local image upload validation, crop zoom & shape controls, and 1-click reset to default
// (Morandi initial for Bot / 2x2 Member Collage for Group). Stored in client-side local persistence.
import { useRef, useState } from 'react'
import { Upload, RotateCcw } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from './dialog'
import { Button } from './button'
import { SelectableOptionCard } from './SelectableOptionCard'
import { BotAvatarWithPresence, type CustomAvatarMeta } from './BotAvatarWithPresence'
import { GroupAvatar, type GroupAvatarMember } from './GroupAvatar'
import { toastError, toastOk } from '@/toast'

const MAX_AVATAR_BYTES = 2 * 1024 * 1024 // 2 MB

export interface AvatarSetupDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  mode: 'bot' | 'group'
  entityId: string
  entityName: string
  colorToken?: string
  groupMembers?: GroupAvatarMember[]
  currentAvatar?: CustomAvatarMeta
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
  onSave,
}: AvatarSetupDialogProps) {
  const { t } = useTranslation()
  const fileRef = useRef<HTMLInputElement | null>(null)
  const [dataUrl, setDataUrl] = useState<string | undefined>(currentAvatar?.dataUrl)
  const [shape, setShape] = useState<'rounded' | 'circle'>(currentAvatar?.shape ?? 'rounded')
  const [zoom, setZoom] = useState<number>(currentAvatar?.zoom ?? 1)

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
        setDataUrl(reader.result)
      }
    }
    reader.readAsDataURL(file)
  }

  const handleApply = () => {
    if (!dataUrl) {
      onSave(null)
    } else {
      onSave({ dataUrl, shape, zoom })
    }
    toastOk(t('avatar.saved'))
    onOpenChange(false)
  }

  const handleReset = () => {
    setDataUrl(undefined)
    setZoom(1)
    setShape('rounded')
  }

  const previewMeta: CustomAvatarMeta | undefined = dataUrl ? { dataUrl, shape, zoom } : undefined

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent data-slot="avatar-setup-dialog" className="w-[min(460px,calc(100vw-32px))]">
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
            <Button size="sm" variant="default" onClick={() => fileRef.current?.click()}>
              <Upload className="size-3.5" />
              {t('avatar.uploadBtn')}
            </Button>
            {dataUrl && (
              <Button size="sm" variant="ghost" onClick={handleReset}>
                <RotateCcw className="size-3.5" />
                {mode === 'group' ? t('avatar.resetMosaic') : t('avatar.resetDefault')}
              </Button>
            )}
          </div>

          {dataUrl && (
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
          <Button variant="ghost" size="sm" onClick={() => onOpenChange(false)}>
            {t('common.cancel')}
          </Button>
          <Button variant="primary" size="sm" onClick={handleApply}>
            {t('common.save')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
