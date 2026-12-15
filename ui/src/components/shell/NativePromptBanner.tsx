// §3.4 Non-focus-stealing neutral top strip while awaiting macOS native NSPanel confirmation.
import { useTranslation } from 'react-i18next'
import { Shield } from 'lucide-react'
import { useAppStore } from '@/store'

export function NativePromptBanner() {
  const { t } = useTranslation()
  const pendingCount = useAppStore((s) => s.nativePromptPendingCount)

  if (pendingCount <= 0) return null

  return (
    <div
      role="status"
      aria-live="polite"
      data-slot="native-prompt-banner"
      className="hx-enter-subtle pointer-events-none flex h-[34px] shrink-0 items-center justify-center gap-2 border-b border-line-soft bg-inset px-4 text-[12px] text-ink-2"
    >
      <span
        aria-hidden="true"
        className="size-3 shrink-0 animate-[hx-spin_0.8s_linear_infinite] rounded-full border-[1.5px] border-line-strong border-t-ink"
      />
      <Shield className="size-3.5 shrink-0 text-ink-3" />
      <span className="truncate">{t('shell.nativePromptWaiting')}</span>
    </div>
  )
}
