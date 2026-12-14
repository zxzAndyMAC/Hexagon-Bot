import i18n from 'i18next'
import { initReactI18next } from 'react-i18next'
import en from './locales/en.json'
import zhCN from './locales/zh-CN.json'
import zhTW from './locales/zh-TW.json'
import ja from './locales/ja.json'
import es from './locales/es.json'
import pt from './locales/pt.json'
import fr from './locales/fr.json'

export const SUPPORTED = ['zh-CN', 'zh-TW', 'en', 'ja', 'es', 'pt', 'fr'] as const
export type Locale = (typeof SUPPORTED)[number]

export const LOCALE_LABELS: Record<Locale, string> = {
  'zh-CN': '简体中文',
  'zh-TW': '繁體中文',
  en: 'English',
  ja: '日本語',
  es: 'Español',
  pt: 'Português',
  fr: 'Français',
}

const STORAGE_KEY = 'hexagon.lang'

export function detectLang(sysOverride?: string): Locale {
  const stored = typeof localStorage !== 'undefined' ? localStorage.getItem(STORAGE_KEY) : null
  const sys =
    sysOverride ??
    (typeof navigator !== 'undefined' ? navigator.languages?.[0] ?? navigator.language : null)
  const raw = stored ?? sys ?? 'en'
  const c = raw.toLowerCase()
  if (c.startsWith('zh')) return /hant|tw|hk|mo/.test(c) ? 'zh-TW' : 'zh-CN'
  for (const l of ['en', 'ja', 'es', 'pt', 'fr'] as const) {
    if (c === l || c.startsWith(`${l}-`)) return l
  }
  return 'en'
}

export function setLang(l: Locale) {
  if (typeof localStorage !== 'undefined') {
    localStorage.setItem(STORAGE_KEY, l)
  }
  return i18n.changeLanguage(l)
}

if (!i18n.isInitialized) {
  void i18n.use(initReactI18next).init({
    resources: {
      en: { translation: en },
      'zh-CN': { translation: zhCN },
      'zh-TW': { translation: zhTW },
      ja: { translation: ja },
      es: { translation: es },
      pt: { translation: pt },
      fr: { translation: fr },
    },
    lng: detectLang(),
    supportedLngs: [...SUPPORTED],
    fallbackLng: 'en',
    interpolation: { escapeValue: false },
  })
}

export default i18n
