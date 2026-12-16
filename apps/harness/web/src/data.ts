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

// Order reads relative to completed writes, including reads still in flight.
let sequence = 0
export function requestMark() { return ++sequence }

// Schedule the next poll only after the previous one resolves. Keep the last
// snapshot on transient errors but never display it under a different URL.
export function useData<T>(path: string | null, interval: number | (() => number) = 0) {
  const [snapshot, setSnapshot] = useState<{ path: string; started?: number; value?: T; error?: Error }>()
  const [revision, bump] = useState(0)
  const refresh = useCallback(() => bump(n => n + 1), [])
  const check = useRef<(() => void) | null>(null)
  const reconcile = useCallback(() => check.current?.(), [])
  useEffect(() => {
    if (path === null) return
    let aborted = false
    let reading = false
    let pending = false
    let timer: number
    const controller = new AbortController()
    async function update() {
      if (!path) return
      reading = true
      try {
        const started = requestMark()
        const value = await api<T>(path, 'GET', undefined, AbortSignal.any([controller.signal, AbortSignal.timeout(30_000)]))
        if (!aborted) setSnapshot({ path, value, started })
      } catch (error) {
        if (!aborted) setSnapshot(prev => ({ ...(prev?.path === path ? prev : {}), path, error: error as Error }))
      }
      reading = false
      if (!aborted && pending) {
        pending = false
        void update()
      } else if (!aborted && interval) {
        const delay = typeof interval === 'function' ? interval() : interval
        timer = window.setTimeout(update, document.hidden ? 20_000 : delay)
      }
    }
    // Stream hints can arrive faster than a slow history read. Preserve
    // that response and coalesce all hints into one trailing request.
    check.current = () => {
      clearTimeout(timer)
      if (reading) pending = true
      else void update()
    }
    void update()
    const visible = () => { if (!document.hidden) refresh() }
    window.addEventListener('online', refresh)
    document.addEventListener('visibilitychange', visible)
    return () => {
      check.current = null
      aborted = true
      controller.abort()
      clearTimeout(timer)
      window.removeEventListener('online', refresh)
      document.removeEventListener('visibilitychange', visible)
    }
  }, [path, interval, revision, refresh])
  const active = snapshot?.path === path ? snapshot : null
  return { data: active?.value, started: active?.started, error: active?.error, refresh, reconcile }
}
