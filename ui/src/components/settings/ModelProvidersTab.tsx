// Model Providers Settings Tab (59 presets, 24-32px brand SVGs, zero horizontal scroll,
// real PrepareService -> BeginCredentialEnrollment (hex_native_command) -> CreateService,
// and strict #233 honest status projection: LocalNoKey+Untested !== Ready!).
import { useEffect, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { CheckCircle2, Image, Plus, RefreshCw, Search, Trash2, Zap } from 'lucide-react'
import type { ModelServiceProtocol, ProviderPresetView, ServiceView } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { ProviderIcon } from '@/components/ProviderIcon'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { Input } from '@/components/ui/input'
import { Switch } from '@/components/ui/switch'
import { AccountProfilesSection } from './AccountProfilesSection'
import { SecretProvidersSection } from './SecretProvidersSection'

function honestServiceStatus(
  svc: ServiceView,
  t: (k: string, opts?: Record<string, unknown>) => string,
): { code: string; label: string; dot: 'on' | 'err' | 'off' } {
  if (svc.test_state.kind === 'verified') {
    return {
      code: 'verified',
      label: t('providers.statusVerified', {
        ms: svc.test_state.latency_ms,
      }),
      dot: 'on',
    }
  }
  if (svc.test_state.kind === 'reachable') {
    return {
      code: 'ready',
      label: t('providers.statusReady', {
        ms: svc.test_state.latency_ms,
        count: svc.test_state.model_count,
      }),
      dot: 'on',
    }
  }
  if (svc.test_state.kind === 'failed') {
    return {
      code: 'failed',
      label: svc.test_state.summary || t('providers.statusFailed'),
      dot: 'err',
    }
  }
  // #233 Strict honest projection for untested services:
  if (svc.key_state.kind === 'local_no_key') {
    return {
      code: 'local_pending_first_send',
      label: t('providers.statusLocalPending'),
      dot: 'off',
    }
  }
  if (svc.key_state.kind === 'stored') {
    return {
      code: 'configured_unverified',
      label: t('providers.statusConfiguredUnverified'),
      dot: 'off',
    }
  }
  return {
    code: 'key_missing',
    label: t('providers.statusKeyMissing'),
    dot: 'off',
  }
}

function resolveProviderPresetIconKey(
  presetId: string | null | undefined,
  brandKey: string | null | undefined,
): string {
  if (presetId === 'doubao') return 'doubao'
  return brandKey ?? presetId ?? 'openai'
}

export function ModelProvidersTab() {
  const { t } = useTranslation()
  const presets = useAppStore((s) => s.providerPresets)
  const services = useAppStore((s) => s.services)
  const serviceModelsById = useAppStore((s) => s.serviceModelsById)
  const enrollmentPending = useAppStore((s) => s.serviceEnrollmentPending)
  const refreshServices = useAppStore((s) => s.refreshServices)
  const prepareService = useAppStore((s) => s.prepareService)
  const beginCredentialEnrollment = useAppStore((s) => s.beginCredentialEnrollment)
  const createService = useAppStore((s) => s.createService)
  const setServiceEnabled = useAppStore((s) => s.setServiceEnabled)
  const deleteService = useAppStore((s) => s.deleteService)
  const testService = useAppStore((s) => s.testService)
  const fetchServiceModels = useAppStore((s) => s.fetchServiceModels)
  const appSettings = useAppStore((s) => s.appSettings)
  const setImageGenerationRoute = useAppStore((s) => s.setImageGenerationRoute)

  const [query, setQuery] = useState('')
  const [category, setCategory] = useState<string>('all')
  const [selectedPreset, setSelectedPreset] = useState<ProviderPresetView | null>(null)
  const [draftName, setDraftName] = useState('')
  const [draftBaseUrl, setDraftBaseUrl] = useState('')
  const [draftProtocol, setDraftProtocol] = useState<ModelServiceProtocol>('open_ai_chat')
  const [draftLocalNoKey, setDraftLocalNoKey] = useState(false)
  const [testingId, setTestingId] = useState<string | null>(null)
  const [verifyingId, setVerifyingId] = useState<string | null>(null)
  const [fetchingId, setFetchingId] = useState<string | null>(null)

  useEffect(() => {
    void refreshServices()
  }, [refreshServices])

  const filteredPresets = useMemo(() => {
    const q = query.trim().toLowerCase()
    return presets.filter((p) => {
      if (category !== 'all' && p.category !== category) return false
      if (!q) return true
      return (
        p.name.toLowerCase().includes(q) ||
        p.id.toLowerCase().includes(q) ||
        p.brand_key.toLowerCase().includes(q)
      )
    })
  }, [presets, query, category])

  const startFromPreset = (preset: ProviderPresetView) => {
    setSelectedPreset(preset)
    setDraftName(preset.name)
    setDraftBaseUrl(preset.default_base_url)
    setDraftProtocol(preset.protocol)
    setDraftLocalNoKey(preset.category === 'local')
  }

  const handleCreateService = async () => {
    if (!draftName.trim() || !draftBaseUrl.trim()) return
    const prepared = await prepareService({
      preset_id: selectedPreset?.id ?? null,
      brand_key: selectedPreset?.brand_key ?? null,
      name: draftName.trim(),
      protocol: draftProtocol,
      base_url: draftBaseUrl.trim(),
      local_no_key: draftLocalNoKey,
    })
    if (!prepared) return

    let receiptId: string | null = null
    if (prepared.requires_credential_enrollment && !draftLocalNoKey) {
      const challenge = await beginCredentialEnrollment(prepared.draft_id)
      if (!challenge) {
        // User cancelled or host rejected enrollment -> restore gracefully without error toast.
        return
      }
      receiptId = challenge.credential_receipt_id ?? null
    }

    const created = await createService(prepared.draft_id, receiptId, true)
    if (created) {
      setSelectedPreset(null)
      setDraftName('')
      setDraftBaseUrl('')
    }
  }

  return (
    <div className="flex min-w-0 flex-col gap-4" data-slot="model-providers-tab">
      {/* Configured Direct Services */}
      <section className="flex min-w-0 flex-col gap-2">
        <div className="flex items-center justify-between gap-2">
          <h3 className="text-[13px] font-semibold text-ink">
            {t('providers.configuredTitle', { count: services.length })}
          </h3>
          <Button size="xs" variant="ghost" onClick={() => void refreshServices()}>
            <RefreshCw className="size-3" />
            {t('common.refresh')}
          </Button>
        </div>

        {services.length === 0 ? (
          <div className="rounded-[var(--r-card)] bg-inset px-3 py-4 text-center text-[12px] text-ink-3">
            {t('providers.emptyConfigured')}
          </div>
        ) : (
          <div className="flex flex-col gap-2">
            {services.map((svc) => {
              const st = honestServiceStatus(svc, t)
              const fetchedModels = serviceModelsById[svc.id] ?? []
              return (
                <div
                  key={svc.id}
                  data-service-card={svc.id}
                  data-service-status={st.code}
                  className="flex min-w-0 flex-col gap-2 rounded-[var(--r-card)] bg-surface p-3 shadow-[var(--shadow-card)]"
                >
                  <div className="flex min-w-0 items-center justify-between gap-2">
                    <div className="flex min-w-0 items-center gap-2.5">
                      <ProviderIcon iconKey={resolveProviderPresetIconKey(svc.preset_id, svc.brand_key)} size={24} />
                      <div className="min-w-0">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="truncate text-[13px] font-medium text-ink">{svc.name}</span>
                          <Badge variant="neutral" data-service-status-badge>
                            <Dot tone={st.dot} />
                            {st.label}
                          </Badge>
                        </div>
                        <div className="truncate font-mono text-[11px] text-ink-3">
                          {svc.endpoint_display}
                          {svc.key_state.kind === 'stored' && ` · ${svc.key_state.fingerprint_redacted}`}
                        </div>
                      </div>
                    </div>
                    <Switch
                      checked={svc.enabled}
                      aria-label={svc.name}
                      onCheckedChange={(checked) => void setServiceEnabled(svc.id, svc.rev, checked)}
                    />
                  </div>

                  <div className="flex flex-wrap items-center gap-1.5">
                    <Button
                      size="xs"
                      variant="default"
                      loading={testingId === svc.id}
                      data-service-test-btn={svc.id}
                      onClick={async () => {
                        setTestingId(svc.id)
                        try {
                          await testService(svc.id, 'catalog')
                        } finally {
                          setTestingId(null)
                        }
                      }}
                    >
                      <Zap className="size-3" />
                      {t('providers.testConnection')}
                    </Button>
                    {svc.key_state.kind === 'stored' && (
                      <Button
                        size="xs"
                        variant="default"
                        loading={verifyingId === svc.id}
                        data-service-verify-minimal-btn={svc.id}
                        onClick={async () => {
                          setVerifyingId(svc.id)
                          try {
                            const presetMatch = presets.find((p) => p.id === svc.preset_id)
                            const targetModel =
                              fetchedModels[0]?.id ?? presetMatch?.example_models[0] ?? 'gpt-4o-mini'
                            await testService(svc.id, 'minimal_generation', targetModel)
                          } finally {
                            setVerifyingId(null)
                          }
                        }}
                      >
                        <CheckCircle2 className="size-3" />
                        {t('providers.verifyMinimalBtn')}
                      </Button>
                    )}
                    <Button
                      size="xs"
                      variant={
                        appSettings.image_generation_route?.service_id === svc.id ? 'primary' : 'ghost'
                      }
                      data-service-image-route-btn={svc.id}
                      onClick={() => {
                        const isCurrent = appSettings.image_generation_route?.service_id === svc.id
                        if (isCurrent) {
                          void setImageGenerationRoute(null)
                        } else {
                          const presetMatch = presets.find((p) => p.id === svc.preset_id)
                          const modelId =
                            fetchedModels[0]?.id ?? presetMatch?.example_models[0] ?? 'gpt-image-1'
                          void setImageGenerationRoute({ service_id: svc.id, model_id: modelId })
                        }
                      }}
                    >
                      <Image className="size-3" />
                      {appSettings.image_generation_route?.service_id === svc.id
                        ? t('providers.imageRouteActive')
                        : t('providers.setImageRouteBtn')}
                    </Button>
                    <Button
                      size="xs"
                      variant="ghost"
                      loading={fetchingId === svc.id}
                      data-service-models-btn={svc.id}
                      onClick={async () => {
                        setFetchingId(svc.id)
                        try {
                          await fetchServiceModels(svc.id)
                        } finally {
                          setFetchingId(null)
                        }
                      }}
                    >
                      {t('providers.fetchModels')} ({fetchedModels.length || svc.model_count})
                    </Button>
                    <Button
                      size="xs"
                      variant="ghost"
                      className="ml-auto text-red-ink"
                      data-service-delete-btn={svc.id}
                      onClick={() => void deleteService(svc.id, svc.rev)}
                    >
                      <Trash2 className="size-3" />
                      {t('common.delete')}
                    </Button>
                  </div>
                </div>
              )
            })}
          </div>
        )}
      </section>

      {/* New / Selected Preset Enrollment Form */}
      {selectedPreset && (
        <section
          data-slot="provider-enrollment-form"
          className="flex min-w-0 flex-col gap-2.5 rounded-[var(--r-card)] border-2 border-[var(--accent)] bg-surface p-3.5"
        >
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <ProviderIcon iconKey={resolveProviderPresetIconKey(selectedPreset.id, selectedPreset.brand_key)} size={24} />
              <span className="text-[13px] font-semibold text-ink">{selectedPreset.name}</span>
            </div>
            <Button size="xs" variant="ghost" onClick={() => setSelectedPreset(null)}>
              {t('common.cancel')}
            </Button>
          </div>

          <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
            <Input
              value={draftName}
              onChange={(e) => setDraftName(e.target.value)}
              placeholder={t('providers.namePlaceholder')}
              aria-label={t('providers.namePlaceholder')}
              data-provider-name-input
              className="h-8 text-[12px]"
            />
            <Input
              value={draftBaseUrl}
              onChange={(e) => setDraftBaseUrl(e.target.value)}
              placeholder={t('providers.baseUrlPlaceholder')}
              aria-label={t('providers.baseUrlPlaceholder')}
              data-provider-url-input
              className="h-8 font-mono text-[12px]"
            />
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2">
            <label className="inline-flex cursor-pointer items-center gap-2 text-[12px] text-ink-2">
              <Switch
                checked={draftLocalNoKey}
                onCheckedChange={setDraftLocalNoKey}
                aria-label={t('providers.localNoKeyLabel')}
                data-provider-local-switch
              />
              <span>{t('providers.localNoKeyLabel')}</span>
            </label>
            <Button
              size="xs"
              variant="primary"
              loading={enrollmentPending}
              data-provider-create-btn
              onClick={() => void handleCreateService()}
            >
              <Plus className="size-3" />
              {draftLocalNoKey ? t('providers.saveLocalBtn') : t('providers.enrollAndSaveBtn')}
            </Button>
          </div>
        </section>
      )}

      {/* 59 Provider Presets Catalog (zero horizontal overflow) */}
      <section className="flex min-w-0 flex-col gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <div className="relative min-w-[160px] flex-1">
            <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-ink-3" />
            <Input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t('providers.searchPresetsPlaceholder', { count: presets.length })}
              aria-label={t('providers.searchPresetsPlaceholder', { count: presets.length })}
              data-provider-preset-search
              className="h-8 pl-8 text-[12px]"
            />
          </div>
          <div className="flex flex-wrap items-center gap-1">
            {(['all', 'flagship', 'china', 'aggregator', 'cloud', 'local'] as const).map((cat) => (
              <button
                key={cat}
                type="button"
                onClick={() => setCategory(cat)}
                className={[
                  'hx-focus cursor-pointer rounded-[var(--r-xs)] px-2 py-1 text-[11px] transition-colors',
                  category === cat ? 'bg-hover font-medium text-ink' : 'text-ink-3 hover:text-ink',
                ].join(' ')}
              >
                {t(`providers.cat_${cat}`)}
              </button>
            ))}
          </div>
        </div>

        <div
          data-slot="provider-presets-grid"
          className="grid max-h-[260px] grid-cols-1 gap-1.5 overflow-y-auto pr-0.5 sm:grid-cols-2"
        >
          {filteredPresets.map((preset) => (
            <button
              key={preset.id}
              type="button"
              data-provider-preset={preset.id}
              onClick={() => startFromPreset(preset)}
              className="hx-focus flex min-w-0 cursor-pointer items-center gap-2.5 rounded-[var(--r-sm)] bg-inset px-2.5 py-2 text-left transition-colors hover:bg-hover"
            >
              <ProviderIcon iconKey={resolveProviderPresetIconKey(preset.id, preset.brand_key)} size={24} />
              <div className="min-w-0 flex-1">
                <div className="truncate text-[12.5px] font-medium text-ink">{preset.name}</div>
                <div className="truncate font-mono text-[10.5px] text-ink-3">{preset.default_base_url}</div>
              </div>
              <Plus className="size-3.5 shrink-0 text-ink-3" />
            </button>
          ))}
        </div>
      </section>

      <AccountProfilesSection />
      <SecretProvidersSection />
    </div>
  )
}
