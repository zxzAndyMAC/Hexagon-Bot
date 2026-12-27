// ADE-CORE-P2 Wave P2-C: Account Hot-Switch Cost Confirmation Modal.
// Shows estimated KV cache rebuild tokens & micro-USD cost before confirming active switch.
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowLeftRight, Flame, X } from 'lucide-react'
import { useAppStore } from '@/store'
import { formatMicroUsdCost } from '@/stores/accountsSecretsSlice'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Switch } from '@/components/ui/switch'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogIcon,
  DialogTitle,
} from '@/components/ui/dialog'

export function AccountSwitchCostModal() {
  const { t } = useTranslation()
  const open = useAppStore((s) => s.accountSwitchModalOpen)
  const preview = useAppStore((s) => s.pendingAccountSwitchPreview)
  const busy = useAppStore((s) => s.accountSwitchBusy)
  const confirmSessionAccountSwitch = useAppStore((s) => s.confirmSessionAccountSwitch)
  const cancelAccountSwitchModal = useAppStore((s) => s.cancelAccountSwitchModal)

  const [useShadowDraft, setUseShadowDraft] = useState(true)

  if (!preview) return null

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        if (!next) cancelAccountSwitchModal()
      }}
    >
      <DialogContent
        data-slot="account-switch-cost-modal"
        className="flex w-[min(480px,calc(100vw-32px))] flex-col gap-4 p-5"
      >
        <DialogHeader>
          <DialogIcon tone="warn">
            <ArrowLeftRight className="size-4" />
          </DialogIcon>
          <div className="min-w-0 flex-1">
            <DialogTitle>{t('p2c.switchModalTitle')}</DialogTitle>
            <DialogDescription>{t('p2c.switchModalSubtitle')}</DialogDescription>
          </div>
          <IconButton label={t('common.close')} size="sm" onClick={cancelAccountSwitchModal}>
            <X className="size-3.5" />
          </IconButton>
        </DialogHeader>

        <div className="flex flex-col gap-2.5 rounded-[var(--r-card)] bg-inset p-3 text-[12.5px]">
          <div className="flex items-center justify-between gap-2">
            <span className="text-ink-2">{t('p2c.switchFromToLabel')}</span>
            <span className="font-mono font-medium text-ink" data-switch-accounts-pair>
              {preview.from_account_id} → {preview.to_account_id}
            </span>
          </div>
          <div className="flex items-center justify-between gap-2">
            <span className="text-ink-2">{t('p2c.switchRebuildTokensLabel')}</span>
            <span className="font-mono font-medium text-ink tabular-nums" data-switch-rebuild-tokens>
              {(preview.est_cache_rebuild_tokens ?? 0).toLocaleString()} tok
            </span>
          </div>
          <div className="flex items-center justify-between gap-2">
            <span className="text-ink-2">{t('p2c.switchEstCostLabel')}</span>
            <Badge variant="warn" className="font-mono tabular-nums" data-switch-est-cost>
              {formatMicroUsdCost(preview.est_cost_microusd)}
            </Badge>
          </div>
        </div>

        <p
          role="note"
          data-account-manual-only-notice
          className="rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[11.5px] leading-relaxed text-ink-2 ring-1 ring-line-soft"
        >
          {t('p2c.manualSwitchOnlyNotice')}
        </p>

        {preview.has_shadow_draft && (
          <label className="flex items-center justify-between gap-2 rounded-[var(--r-sm)] bg-surface px-3 py-2 text-[12px] shadow-[var(--shadow-card)]">
            <span className="flex items-center gap-1.5 text-ink">
              <Flame className="size-3.5 text-accent-ink" />
              {t('p2c.switchUseShadowDraft')}
            </span>
            <Switch
              checked={useShadowDraft}
              onCheckedChange={setUseShadowDraft}
              aria-label={t('p2c.switchUseShadowDraft')}
              data-switch-shadow-draft-toggle
            />
          </label>
        )}

        <DialogFooter>
          <Button
            size="sm"
            variant="default"
            data-switch-cancel-btn
            onClick={cancelAccountSwitchModal}
          >
            {t('p2c.switchCancel')}
          </Button>
          <Button
            size="sm"
            variant="primary"
            loading={busy}
            data-switch-confirm-btn
            onClick={() => void confirmSessionAccountSwitch(Boolean(preview.has_shadow_draft && useShadowDraft))}
          >
            {t('p2c.switchConfirm')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
