// Single source of truth for frontend app version fallback (aligned with Cargo.toml & ui/package.json).
export const DEFAULT_APP_VERSION = '4.16.0' as const

const rawEnvVersion =
  typeof import.meta !== 'undefined' && typeof import.meta.env?.VITE_APP_VERSION === 'string'
    ? import.meta.env.VITE_APP_VERSION.trim()
    : ''

export const APP_VERSION: string = rawEnvVersion || DEFAULT_APP_VERSION
