// 设置「权限」·读取项目外的文件（components E5，ADR 0103，2026-10-26 负责人裁决）。
// 应用级开关（对所有项目生效，无项目时也显示），默认开；宿主确认前不乐观翻转（A10 加载行）。
// 关掉只收 Agent 的项目外读面与输入条项目外路径块；图片附件是复制进项目，不受影响。
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { api, errText } from '../../api'
import { useUiStore } from '../../store'
import { Switch } from '@/components/ui/switch'
import { Group, SRow } from './kit'
import { useBusyAction } from '../../useBusyAction'

export function OutsideReadRow() {
  const { t } = useTranslation()
  const pushToast = useUiStore((s) => s.pushToast)
  const [enabled, setEnabled] = useState<boolean | null>(null)
  const { busy, run } = useBusyAction()

  useEffect(() => {
    api.outsideReadGet().then(setEnabled).catch((e) => pushToast(errText(e), 'err'))
  }, [pushToast])

  const toggle = (on: boolean) => run(async () => {
    await api.outsideReadSet(on)
    setEnabled(on)
  })

  return (
    <Group>
      <SRow label={t('settings.outsideRead.title')}
        hint={<>{t('settings.outsideRead.hint')}<br />{t('settings.outsideRead.tcc')}</>}>
        <Switch
          data-outside-read
          aria-label={t('settings.outsideRead.title')}
          checked={enabled === true}
          disabled={enabled === null}
          loading={busy}
          onCheckedChange={(on) => void toggle(on)}
        />
      </SRow>
    </Group>
  )
}
