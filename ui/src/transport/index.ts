export * from './client'
export * from './connectionSupervisor'
export * from './nativeCommandRouting'
export * from './tauriTransport'
export * from './demoTransport'

import { isTauriRuntime, type HexClient } from './client'
import { TauriTransport } from './tauriTransport'
import { DemoTransport } from './demoTransport'

export function createHexClient(): HexClient {
  return isTauriRuntime() ? new TauriTransport() : new DemoTransport()
}
