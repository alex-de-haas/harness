import { useCallback, useEffect, useRef, useState } from 'react'
import { api, HttpError, sidebarEvents } from './api'
import type { Chat } from './model'
import type { Workspace } from './workspaces'

type Snapshot = { chats: Chat[]; workspaces: Workspace[] }
type Changes<T> = { updated: T[]; removed: string[] }
type Patch = { chats?: Changes<Chat>; workspaces?: Changes<Workspace> }

// Harness emits UTC with zero to nine fractional digits. Keep sub-millisecond
// ordering when a PATCH and a sidebar event arrive in the same millisecond.
function timestampKey(value: string) {
  return value.replace(/(?:\.(\d+))?Z$/, (_, fraction = '') => '.' + fraction.padEnd(9, '0'))
}

function compareUpdated(a: string, b: string) {
  if (a === b) return 0
  const left = timestampKey(a)
  const right = timestampKey(b)
  return left > right ? 1 : left < right ? -1 : 0
}

// A PATCH response can precede its sidebar event. Don't let an older snapshot
// or an unrelated chat event put the composer back into the previous state.
function latestWorkspaces(previous: Workspace[], incoming: Workspace[]) {
  const known = new Map(previous.map(row => [row.id, row]))
  return incoming.map(row => {
    const old = known.get(row.id)
    return old && compareUpdated(old.updatedAt, row.updatedAt) > 0 ? { ...old, summary: row.summary } : row
  })
}

function merge<T extends { id: string; updatedAt: string; pinned?: boolean }>(rows: T[], patch?: Changes<T>) {
  if (!patch) return rows
  const byId = new Map(rows.map(row => [row.id, row]))
  for (const id of patch.removed) byId.delete(id)
  for (const row of patch.updated) byId.set(row.id, row)
  return [...byId.values()].sort((a, b) => Number(!!b.pinned) - Number(!!a.pinned)
    || compareUpdated(b.updatedAt, a.updatedAt))
}

// Harness emits one JSON data line per event. Each connection starts at
// revision one with a complete snapshot, so no client-side replay is needed.
export async function* readSidebar(body: ReadableStream<Uint8Array>, heartbeat: () => void) {
  const reader = body.getReader()
  const decoder = new TextDecoder('utf-8', { fatal: true })
  let buffer = ''
  let revision = 0
  let current: Snapshot | undefined
  try {
    while (true) {
      const { done, value } = await reader.read()
      if (done) return
      heartbeat()
      const frames = (buffer + decoder.decode(value, { stream: true })).split(/\r?\n\r?\n/)
      buffer = frames.pop()!
      if (buffer.length > 8 * 1024 * 1024) throw new Error('Слишком большое обновление меню')
      for (const frame of frames) {
        const data = /^data: ?(.*)$/m.exec(frame)?.[1]
        if (!data) continue
        const event = /^event: ?(.*)$/m.exec(frame)?.[1]
        const id = /^id: ?(.*)$/m.exec(frame)?.[1]
        if (id !== String(++revision)) throw new Error('Пропущено обновление меню')
        if (event === 'snapshot' && !current) {
          const snapshot: Snapshot = JSON.parse(data)
          if (!Array.isArray(snapshot.chats) || !Array.isArray(snapshot.workspaces)) throw new Error('Нет списка чатов')
          current = snapshot
        } else if (event === 'patch' && current) {
          const patch: Patch = JSON.parse(data)
          current = { chats: merge(current.chats, patch.chats), workspaces: merge(current.workspaces, patch.workspaces) }
        } else throw new Error('Некорректное обновление меню')
        yield current
      }
    }
  } finally { await reader.cancel().catch(() => {}) }
}

export function useSidebar() {
  const [state, setState] = useState<{ data?: Snapshot; error?: Error }>({})
  const retry = useRef<() => void>(() => {})
  const refresh = useCallback(() => retry.current(), [])
  function applyWorkspace(workspace: Workspace) {
    setState(old => {
      if (!old.data) return old
      const workspaces = old.data.workspaces.map(row =>
        row.id === workspace.id && compareUpdated(row.updatedAt, workspace.updatedAt) <= 0
          ? { ...workspace, summary: row.summary } : row)
      return { data: { ...old.data, workspaces } }
    })
  }
  function receive(data: Snapshot) {
    setState(old => ({ data: { ...data, workspaces: latestWorkspaces(old.data?.workspaces ?? [], data.workspaces) } }))
  }
  useEffect(() => {
    let attempt: AbortController | undefined
    let timer: number
    let connected = false
    let delay = 1000
    function stop() {
      clearTimeout(timer)
      attempt?.abort()
      connected = false
    }
    async function connect() {
      stop()
      const controller = new AbortController()
      attempt = controller
      const { signal } = controller
      const timeout = new AbortController()
      let watchdog: number | undefined
      function heartbeat() {
        clearTimeout(watchdog)
        watchdog = window.setTimeout(() => timeout.abort(), 45_000)
      }
      let legacy = false
      try {
        watchdog = window.setTimeout(() => timeout.abort(), 10_000)
        const response = await sidebarEvents(AbortSignal.any([signal, timeout.signal]))
        if (!response.body || !response.headers.get('content-type')?.startsWith('text/event-stream')) {
          await response.body?.cancel()
          legacy = true
        } else {
          for await (const data of readSidebar(response.body, heartbeat)) {
            if (signal.aborted) return
            connected = true
            receive(data)
          }
        }
      } catch (error) {
        if (error instanceof HttpError && [401, 403].includes(error.status)) {
          if (!signal.aborted) setState({ error })
          return
        }
        legacy = error instanceof HttpError && error.status === 404
      } finally {
        clearTimeout(watchdog)
      }
      if (signal.aborted) return
      if (connected) delay = 1000
      connected = false
      // Only a failed stream uses snapshot reads. Clear stale merge evidence
      // immediately, even when the offline read also fails.
      setState(old => old.data ? { data: { ...old.data, workspaces: old.data.workspaces.map(area => ({ ...area, summary: null })) } } : old)
      try {
        const data = await api<Snapshot>(legacy ? 'chats' : 'sidebar', 'GET', undefined,
          AbortSignal.any([signal, AbortSignal.timeout(10_000)]))
        if (!signal.aborted) receive({ chats: data.chats, workspaces: data.workspaces ?? [] })
      } catch (error) {
        if (signal.aborted) return
        setState(old => ({ ...old, error: error as Error }))
      }
      if (!signal.aborted) {
        timer = window.setTimeout(connect, legacy ? 15_000 : delay)
        delay = Math.min(delay * 2, 30_000)
      }
    }
    retry.current = () => { if (!connected) void connect() }
    const visible = () => { if (!document.hidden && !connected) void connect() }
    const restore = (event: PageTransitionEvent) => { if (event.persisted) void connect() }
    window.addEventListener('online', visible)
    window.addEventListener('pageshow', restore)
    document.addEventListener('visibilitychange', visible)
    void connect()
    return () => {
      stop()
      window.removeEventListener('online', visible)
      window.removeEventListener('pageshow', restore)
      document.removeEventListener('visibilitychange', visible)
    }
  }, [])
  return { ...state, refresh, applyWorkspace }
}
