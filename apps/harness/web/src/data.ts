import { useCallback, useEffect, useRef, useState } from 'react'
import { toast } from 'sonner'
import { api } from './api'

export function useAction() {
  const locked = useRef(false)
  const [busy, setBusy] = useState(false)
  async function run(action: () => Promise<void>) {
    if (locked.current) return
    locked.current = true
    setBusy(true)
    try { await action() }
    catch (error) { toast.error(error instanceof Error ? error.message : 'Не удалось выполнить действие.') }
    finally { locked.current = false; setBusy(false) }
  }
  return { run, busy }
}

// Schedule the next poll only after the previous one resolves. Keep the last
// snapshot on transient errors but never display it under a different URL.
export function useData<T>(path: string | null, interval = 0) {
  const [snapshot, setSnapshot] = useState<{ path: string; value?: T; error?: Error }>()
  const [revision, bump] = useState(0)
  const refresh = useCallback(() => bump(n => n + 1), [])
  useEffect(() => {
    if (path === null) return
    let aborted = false
    let timer: number
    const controller = new AbortController()
    async function update() {
      if (!path) return
      try {
        const value = await api<T>(path, 'GET', undefined, AbortSignal.any([controller.signal, AbortSignal.timeout(30_000)]))
        if (!aborted) setSnapshot({ path, value })
      } catch (error) {
        if (!aborted) setSnapshot(prev => ({ path, value: prev?.path === path ? prev.value : undefined, error: error as Error }))
      }
      if (!aborted && interval) timer = window.setTimeout(update, document.hidden ? 20_000 : interval)
    }
    void update()
    const visible = () => { if (!document.hidden) refresh() }
    window.addEventListener('online', refresh)
    document.addEventListener('visibilitychange', visible)
    return () => {
      aborted = true
      controller.abort()
      clearTimeout(timer)
      window.removeEventListener('online', refresh)
      document.removeEventListener('visibilitychange', visible)
    }
  }, [path, interval, revision, refresh])
  const active = snapshot?.path === path ? snapshot : null
  return { data: active?.value, error: active?.error, refresh }
}
