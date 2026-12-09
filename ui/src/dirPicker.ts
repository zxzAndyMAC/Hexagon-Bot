// 原生目录选择器薄封装（SPEC-18 §7.1）：只接受文件夹。
// 抽成单点模块以便 Launcher / Wizard 共用，并在 vitest 中无侵入地模拟桌面端选择流程。
import { isTauri } from './api'

export const dirPicker = {
  available: () => isTauri,
  pick: async (): Promise<string | null> => {
    if (!dirPicker.available()) return null
    const { open } = await import('@tauri-apps/plugin-dialog')
    const picked = await open({ directory: true })
    return typeof picked === 'string' ? picked : null
  },
}
