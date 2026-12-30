import type { Chat } from './model'
import type { InspectedPull } from './pulls'

export type WorkspaceSummary = {
  progress?: { completed: number; skipped: number; total: number } | null
  codeStatus?: 'changes' | 'branch' | 'failed' | 'draft' | 'closed' | 'unknown' | 'open' | 'ready' | 'merged' | null
  merged: number
  open: number
  drafts: number
  closed: number
}

export type Workspace = {
  id: string
  title: string
  pinned: boolean
  completed: boolean
  updatedAt: string
  coreId?: string
  summary?: WorkspaceSummary | null
  deleteRequestId?: string
  pendingAppId?: string
  pendingWorkflow?: 'complete' | 'resume'
}

export type Tree = {
  id: string
  core?: boolean
  standaloneRepository?: string
  repositoryOnly?: boolean
  repository: string
  branch: string
  apps: { appId: string; name: string; installed: boolean }[]
  consumers?: { kind: string; reference: string }[]
  sessionChanges?: { path: string; status: string; lineStats?: Stats }[]
  observation?: {
    error?: string; conflict?: boolean
    local?: { fileCount: number; lineStats?: Stats; truncated?: boolean; error?: string }
  }
  detailError?: string
  pullRequests: InspectedPull[]
}

type Stats = { additions: number; deletions: number }

export type Environment = {
  id: string; state: string; revision: number; label: string; previewUrl?: string; error?: string
}
export type Activation = {
  id: string; apps: string[]; phase: string; returnedApps?: string[]
  preparationReleased?: boolean; coreInstance?: string; coreSourceRevision?: string
  coreWorktreeId?: string; coreProject?: string; coreReturned?: boolean; coreSupersededBy?: string; error?: string
}
export type Inspection = {
  workspace: Workspace
  previewsUnavailable?: boolean
  activationsUnavailable?: boolean
  activationPending?: boolean
  detail?: { worktrees: Tree[] }
  environments: Environment[]
  applications: Record<string, {
    state: string; error?: string; apps: { id: string; displayName: string; runtimeState: string; previewUrl?: string }[]
  }>
  activations: Activation[]
}

export function workspacePath(id: string) {
  return 'workspaces/' + encodeURIComponent(id)
}

export function previewLink(url?: string) {
  if (!url || !URL.canParse(url)) return
  const parsed = new URL(url)
  if (['https:', 'http:'].includes(parsed.protocol) && !parsed.username && !parsed.password) return parsed.href
}

export function groupChats(chats: Chat[], areas: Workspace[]) {
  const groups = new Map(areas.map(area => [area.id, [] as Chat[]]))
  const loose: Chat[] = []
  for (const chat of chats) {
    const group = chat.workspaceId ? groups.get(chat.workspaceId) : undefined
    ;(group ?? loose).push(chat)
  }
  const folders = areas.map(area => {
    const members = groups.get(area.id)!
    const finished = area.completed || !!area.deleteRequestId
    const running = !finished && members.some(chat => chat.status === 'running' && !chat.pendingCount)
    const pending = members.reduce((n, chat) => n + (chat.pendingCount ?? 0), 0)
    return { area, members, pending, running, finished }
  })
  // The API already returns the most recently updated workspaces first within each pin state.
  folders.sort((a, b) => Number(b.running) - Number(a.running)
    || Number(a.finished) - Number(b.finished)
    || Number(b.area.pinned) - Number(a.area.pinned))
  return { loose, folders }
}

export function repositoryName(repository: string) {
  return repository.replace(/[\\/]+$/, '').split(/[\\/]/).at(-1)?.replace(/\.git$/, '') || 'Репозиторий'
}

export function changes(tree: Tree) {
  const local = tree.observation?.local
  const files = tree.sessionChanges ?? []
  if (files.length > (local?.fileCount ?? 0)) {
    const stats = files.every(file => file.lineStats)
      ? files.reduce((total, file) => ({
          additions: total.additions + file.lineStats!.additions,
          deletions: total.deletions + file.lineStats!.deletions,
        }), { additions: 0, deletions: 0 }) : undefined
    return { count: files.length, stats, truncated: false }
  }
  return { count: local?.fileCount, stats: local?.lineStats, truncated: local?.truncated }
}
