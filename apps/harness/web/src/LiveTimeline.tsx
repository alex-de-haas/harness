import { type ComponentProps, useEffect, useEffectEvent, useState } from 'react'
import { liveUpdates } from './api'
import type { History, Message } from './model'
import { Timeline } from './Timeline'

type Frame = { sequence: bigint; message: Message }

type Observer = { onFeed: (connected: boolean) => void; reconcile: () => void }

export function useLiveHistory(history?: History, observer?: Observer) {
  const follow = useEffectEvent((connected: boolean) => observer?.onFeed(connected))
  const reconcile = useEffectEvent(() => observer?.reconcile())
  const chat = history?.chat.id
  const job = history?.live?.job
  const seq = history?.live?.sequence
  const watermark = seq && /^\d{1,20}$/.test(seq) ? BigInt(seq) : 0n
  const committed = useEffectEvent(() => watermark)
  const [updates, setUpdates] = useState<{ chat: string; job: string; frames: Frame[] }>()

  useEffect(() => {
    setUpdates(undefined)
    if (!chat || !job) return
    // Keep insertion order across reconnects. A newer frame for the same
    // message replaces its contents without moving it behind later tools.
    const pending = new Map<string, Frame>()
    let timer: number | undefined
    let retry: number
    let check: number
    let backoff = 1000
    let stream: AbortController | undefined
    const publish = () => {
      timer = undefined
      const through = committed()
      for (const [id, frame] of pending) if (frame.sequence <= through) pending.delete(id)
      setUpdates({ chat, job, frames: [...pending.values()] })
    }
    const connect = async () => {
      const current = new AbortController()
      stream = current
      let shared = false
      const started = Date.now()
      const opened = (headers: Headers) => {
        if (current.signal.aborted) return
        const mode = headers.get('x-harness-feed')
        const cursor = headers.get('x-harness-sequence')
        if (cursor && /^\d{1,20}$/.test(cursor) && BigInt(cursor) > committed()) reconcile()
        if (mode === 'retry') backoff = 8000
        if (mode === 'shared') {
          shared = true
          follow(true)
        }
      }
      try {
        const signal = AbortSignal.any([current.signal, AbortSignal.timeout(30_000)])
        for await (const frame of liveUpdates(chat, job, signal, opened)) {
          if (signal.aborted) break
          const id = frame.message.id
          if (frame.sequence <= committed() || frame.sequence <= (pending.get(id)?.sequence ?? 0n)) continue
          backoff = 1000
          pending.set(id, frame)
          timer ??= window.setTimeout(publish, 60)
        }
      } catch { /* History polling is authoritative and reports connectivity errors. */ }
      if (current.signal.aborted) return
      if (shared) {
        follow(false)
        // The worker closes the feed before fetching the confirming snapshot.
        // Keep the normal history timer as a fallback for slow provider reads.
        check = window.setTimeout(() => reconcile(), 500)
        if (Date.now() - started > 2000) backoff = 1000
      }
      retry = window.setTimeout(connect, backoff)
      backoff = Math.min(8000, backoff * 2)
    }
    const stop = () => {
      stream?.abort()
      follow(false)
      clearTimeout(check)
      clearTimeout(retry)
    }
    const visibility = () => {
      stop()
      if (!document.hidden) void connect()
    }
    visibility()
    document.addEventListener('visibilitychange', visibility)
    return () => {
      stop()
      clearTimeout(timer)
      document.removeEventListener('visibilitychange', visibility)
    }
  }, [chat, job])

  if (!history || !updates || updates.chat !== chat || updates.job !== job) return history
  const fresh = new Map<string, Message>()
  // Even a completed live reply can be ahead of the persisted snapshot.
  // Only the history endpoint confirms a saved ID and its quotable text.
  for (const frame of updates.frames) if (frame.sequence > watermark) {
    fresh.set(frame.message.id, { ...frame.message, preview: true })
  }
  if (!fresh.size) return history
  const messages = history.messages.map(item => {
    const next = fresh.get(item.id)
    if (!next) return item
    fresh.delete(item.id)
    // A replayed placeholder must never replace a saved image.
    if (item.role === 'output') return item
    if (item.role === 'tool') return { ...item, ...next }
    return { ...next, pinned: item.pinned }
  })
  return { ...history, messages: messages.concat([...fresh.values()]) }
}

export function LiveTimeline({ onFeed, reconcile, ...props }: ComponentProps<typeof Timeline> & Observer) {
  const history = useLiveHistory(props.history, { onFeed, reconcile })
  return <Timeline {...props} history={history} />
}
