// Wave 3.4A Custom Slash Commands & Deterministic Prompt Template Expansion Slice.
import type { BotId, SlashCommandEntry, WorkspaceScopeId } from '@hexagon/protocol-ts'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import { normalizeProtocolError } from '@/transport'
import type { W3Slice, W3SliceHost } from './w3Types'

export interface SlashCommandsSlice {
  slashCommands: SlashCommandEntry[]
  slashCommandsLoading: boolean
  slashCommandExpanding: boolean
  slashCommandsScopeKey: string | null

  refreshSlashCommands: (
    workspaceScopeId?: WorkspaceScopeId | null,
    botId?: BotId | null,
  ) => Promise<SlashCommandEntry[]>
  expandSlashCommand: (opts: {
    workspaceScopeId?: WorkspaceScopeId | null
    botId?: BotId | null
    command: string
    rawArguments?: string
  }) => Promise<string | null>
  resetSlashCommandsTransient: () => void
}

export function createSlashCommandsSlice<T extends W3Slice & W3SliceHost>(
  set: (partial: Partial<T> | ((state: T) => Partial<T>)) => void,
  get: () => T,
): SlashCommandsSlice {
  let listSeq = 0
  let expandSeq = 0

  return {
    slashCommands: [],
    slashCommandsLoading: false,
    slashCommandExpanding: false,
    slashCommandsScopeKey: null,

    refreshSlashCommands: async (workspaceScopeId = null, botId = null) => {
      const client = get().client
      const seq = ++listSeq
      const scopeKey = `${workspaceScopeId ?? 'global'}::${botId ?? 'any'}`
      set({ slashCommandsLoading: true } as Partial<T>)
      try {
        const res = await client.query({
          op: 'list_slash_commands',
          workspace_scope_id: workspaceScopeId,
          bot_id: botId,
        })
        if (get().client !== client || seq !== listSeq) return []
        if (res.op === 'slash_command_catalog') {
          set({
            slashCommands: res.commands,
            slashCommandsLoading: false,
            slashCommandsScopeKey: scopeKey,
          } as Partial<T>)
          return res.commands
        }
        set({ slashCommandsLoading: false } as Partial<T>)
        return get().slashCommands
      } catch {
        if (get().client !== client || seq !== listSeq) return []
        set({ slashCommandsLoading: false } as Partial<T>)
        return get().slashCommands
      }
    },

    expandSlashCommand: async ({ workspaceScopeId = null, botId = null, command, rawArguments = '' }) => {
      const client = get().client
      const seq = ++expandSeq
      set({ slashCommandExpanding: true } as Partial<T>)
      try {
        const res = await client.command({
          op: 'expand_slash_command',
          workspace_scope_id: workspaceScopeId,
          bot_id: botId,
          command,
          raw_arguments: rawArguments,
        })
        if (get().client !== client || seq !== expandSeq) return null
        set({ slashCommandExpanding: false } as Partial<T>)
        if (res.op === 'slash_command_expanded') {
          return res.expanded_prompt
        }
        return null
      } catch (err) {
        if (get().client !== client || seq !== expandSeq) return null
        set({ slashCommandExpanding: false } as Partial<T>)
        const pe = normalizeProtocolError(err)
        get().pushToast({ tone: 'err', text: formatProtocolErrorMessage(pe), code: pe.code })
        return null
      }
    },

    resetSlashCommandsTransient: () => {
      listSeq += 1
      expandSeq += 1
      set({
        slashCommands: [],
        slashCommandsLoading: false,
        slashCommandExpanding: false,
        slashCommandsScopeKey: null,
      } as unknown as Partial<T>)
    },
  }
}
