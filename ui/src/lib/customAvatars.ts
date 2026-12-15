// Single-source-of-truth custom avatar storage keys (`bot:${id}` / `group:${id}`).

export type CustomAvatarEntityKind = 'bot' | 'group'

export interface CustomAvatarMeta {
  dataUrl?: string
  shape?: 'rounded' | 'circle'
  zoom?: number
}

export function customAvatarKey(kind: CustomAvatarEntityKind, id: string): string {
  return `${kind}:${id}`
}

export function customAvatarKeyForBot(botId: string): string {
  return customAvatarKey('bot', botId)
}

export function customAvatarKeyForGroup(groupId: string): string {
  return customAvatarKey('group', groupId)
}

export function getCustomAvatar(
  customAvatars: Record<string, CustomAvatarMeta>,
  kind: CustomAvatarEntityKind,
  id: string | null | undefined,
): CustomAvatarMeta | undefined {
  if (!id) return undefined
  return customAvatars[customAvatarKey(kind, id)]
}
