export type Model = { id: string; name: string; efforts: string[]; defaultEffort?: string }
export type Connection = { id: string; provider: string; appId?: string; name: string; models: Model[]; ready?: boolean; reason?: string }
export type Target = { connectionId: string; model: string; effort: string | null }
export type Selection = Target & { profileId: string | null }
export type ContextMode = 'none' | 'last' | 'all'
export type ProfileData = Target & { name: string; description?: string; instructions: string; mcpLaunch: boolean; mcpEdit?: boolean; skillIds?: string[] }
export type Profile = ProfileData & { id: string; revision?: number }
export type Catalog = { connections: Connection[]; profiles: Profile[] }
export type Settings = { instructions: string; maxRuns: number }
export type Chat = Selection & {
  id: string
  parentId?: string | null
  linkKind?: 'consult' | 'delegate' | null
  workspaceId?: string
  title: string
  status: 'idle' | 'running' | 'queued' | 'error' | 'interrupted'
  updatedAt: string
  pendingCount?: number
  paused?: boolean
  error?: string
}
export type RunOutput = {
  id: string
  kind: 'file' | 'image' | 'audio' | 'video'
  state: 'generating' | 'saving' | 'ready' | 'failed' | 'cancelled' | 'expired'
  name?: string
  mimeType?: string
  sizeBytes?: number
  url?: string
}
export type Lines = { additions: number; deletions: number }
export type FileEdit = { path: string; kind: 'add' | 'delete' | 'update' | 'unknown'; lines: Lines | null }
export type Message = {
  id: string
  createdAt?: string
  pinned?: boolean
  role: 'user' | 'assistant' | 'tool' | 'system' | 'output' | 'native'
  agents?: import('./NativeAgents').AgentSummary[]
  job?: string
  streaming?: boolean
  preview?: boolean
  text: string
  appIds?: string[]
  files?: { id: string; name: string; sizeBytes: number; mediaType: string }[]
  output?: RunOutput
  failed?: boolean
  deliveryUnknown?: boolean
  failureReason?: string
  retryable?: boolean
  durationMs?: number
  state?: string
  commandLabel?: string
  toolSource?: string
  fileChanges?: { files: FileEdit[]; fileCount: number; lines: Lines | null; partial: boolean }
  diagnosticId?: number
  cleared?: boolean
  retryId?: string
}
export type Queued = Selection & {
  id: string; text: string; reason: string
  editable?: boolean; context?: ContextMode; freshSession?: boolean; awaitingLiveInput?: boolean
  appIds?: string[]; files?: Message['files']
}
export type Question = {
  id: string
  text: string
  options?: { id: string; label: string; description?: string }[]
  required?: boolean
  allowText?: boolean
  multiple?: boolean
}
export type Decision = {
  runId: string
  generation: string
  id: string
  revision: string
  kind: 'question' | 'approval'
  delivery?: 'continue_run' | 'next_turn'
  isBlocking?: boolean
  title?: string
  toolName?: string
  input?: unknown
  questions?: Question[]
}
export type History = {
  chat: Chat
  authors?: Record<string, { connectionId?: string; profileId?: string; appId?: string; firstObservedAt?: string }>
  live?: { job: string; sequence: string }
  liveInput?: boolean
  delivering?: string | null
  recovery?: { job: string; interrupted: boolean; stopping: boolean }
  automaticStop?: { reason: string; canContinue: boolean }
  metrics?: import('./Diagnostics').Metrics | null
  links?: import('./Links').Related[]
  messages: Message[]
  queue: Queued[]
  pending?: Decision[]
  draft?: { prompt: string; appIds: string[] }
}

export function choice(source: Selection): Selection {
  const { connectionId, profileId, model, effort } = source
  return { connectionId, profileId: profileId ?? null, model, effort }
}

export function asSelection(profile: Profile): Selection {
  return choice({ ...profile, profileId: profile.id })
}

export function manual(connection?: Connection, model = connection?.models[0]): Selection {
  const effort = model?.defaultEffort && model.efforts.includes(model.defaultEffort)
    ? model.defaultEffort : model?.efforts[0] ?? null
  return { connectionId: connection?.id ?? '', profileId: null, model: model?.id ?? '', effort }
}

export function initialTarget(connections: Connection[]) {
  return manual(connections.find(c => c.ready !== false && c.models.length))
}

export function different(a: Selection, b: Selection) {
  return a.connectionId !== b.connectionId || a.profileId !== b.profileId || a.model !== b.model || a.effort !== b.effort
}

export function settingsOf({ connections, profiles }: Catalog, value: Selection) {
  const connection = connections.find(c => c.id === value.connectionId)
  const model = connection?.models.find(m => m.id === value.model)
  const profile = profiles.find(p => p.id === value.profileId)
  const valid = connection?.ready !== false && !!model &&
    (model.efforts.length ? model.efforts.includes(value.effort ?? '') : !value.effort) &&
    (!value.profileId || (!!profile && !different(value, asSelection(profile))))
  const label = [connection?.provider, connection?.name, model?.name || value.model, value.effort].filter(Boolean).join(' · ')
  return { connection, model, profile, valid, label }
}

export function groupMessages(messages: Message[]) {
  const groups: Message[][] = []
  for (const message of messages) {
    const last = groups.at(-1)
    if (message.role === 'tool' && last?.[0].role === 'tool') last.push(message)
    else groups.push([message])
  }
  return groups
}

export function route(url: URL) {
  const params = new URLSearchParams(url.hash.slice(1))
  const draft = params.get('draft') ?? url.searchParams.get('draft') ?? ''
  const input = url.searchParams.get('chat') || ''
  const chat = /^[\w-]+$/.test(input) ? input : ''
  const compact = url.pathname.replace(/\/$/, '') === '/assistant'
  return { chat, draft, compact }
}

export function isSend(event: {
  key: string; shiftKey: boolean; ctrlKey: boolean; altKey: boolean; metaKey: boolean; nativeEvent: { isComposing: boolean }
}) {
  return event.key === 'Enter' && !event.nativeEvent.isComposing && !event.shiftKey && !event.ctrlKey && !event.altKey && !event.metaKey
}
