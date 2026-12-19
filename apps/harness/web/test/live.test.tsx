// @vitest-environment jsdom
import { act, cleanup, renderHook } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { useLiveHistory } from '../src/LiveTimeline'
import { useData } from '../src/data'
import type { History } from '../src/model'

afterEach(() => {
  cleanup()
  vi.useRealTimers()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

const start = 9007199254740992n
const history: History = {
  chat: { id: 'chat', title: '', updatedAt: '', status: 'running', connectionId: 'c', model: 'm', profileId: null, effort: null },
  live: { job: 'run', sequence: String(start) },
  messages: [{ id: 'run:one', role: 'assistant', text: 'начало', pinned: true }],
  queue: [],
}
function frame(seq: number, id: string, text: string, job = 'run') {
  const message = { id, role: id === 'run:tool' ? 'tool' : 'assistant', text, streaming: true }
  return JSON.stringify({ job, sequence: String(start + BigInt(seq)), message }) + '\n'
}

function fixture(mode = '') {
  vi.useFakeTimers()
  const feeds: { signal: AbortSignal; stream: ReadableStreamDefaultController<Uint8Array>; path: string }[] = []
  vi.stubGlobal('fetch', async (path: string, { signal }: RequestInit) => {
    const body = new ReadableStream<Uint8Array>({ start(stream) { feeds.push({ path, signal: signal!, stream }) } })
    return new Response(body, { headers: { 'Content-Type': 'application/x-ndjson; charset=UTF-8', 'x-harness-feed': mode } })
  })
  const observer = { onFeed: vi.fn(), reconcile: vi.fn() }
  const hook = renderHook((value: History) => useLiveHistory(value, observer), { initialProps: history })
  return { ...hook, feeds, ...observer }
}
const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms) })

it('slows history reads only on shared feeds and checks the saved turn when one closes', async () => {
  const { feeds, onFeed, reconcile, unmount } = fixture('shared')
  await advance(20)
  expect(onFeed).toHaveBeenLastCalledWith(true)
  feeds[0].stream.close()
  await advance(600)
  expect(onFeed).toHaveBeenLastCalledWith(false)
  expect(reconcile).toHaveBeenCalledOnce()
  await advance(500)
  expect(feeds).toHaveLength(2)
  unmount()
  expect(onFeed).toHaveBeenLastCalledWith(false)
  await advance(1000)
  expect(reconcile).toHaveBeenCalledOnce()
})

it('backs off while the worker is recovering the provider stream', async () => {
  const { feeds, onFeed, reconcile } = fixture('retry')
  feeds[0].stream.close()
  await advance(7500)
  expect(feeds).toHaveLength(1)
  expect(onFeed).not.toHaveBeenCalledWith(true)
  expect(reconcile).not.toHaveBeenCalled()
  await advance(600)
  expect(feeds).toHaveLength(2)
})

it('coalesces repeated feed hints without cancelling a slow history read', async () => {
  vi.useFakeTimers()
  const reads: ((response: Response) => void)[] = []
  vi.stubGlobal('fetch', () => new Promise<Response>(resolve => reads.push(resolve)))
  const delay = vi.fn(() => 5500)
  const { result } = renderHook(() => useData<{ id: number }>('chats/chat', delay))
  for (let i = 0; i < 10; i++) result.current.reconcile()
  expect(reads).toHaveLength(1)
  reads[0](Response.json({ id: 1 }))
  await advance(0)
  expect(result.current.data?.id).toBe(1)
  expect(reads).toHaveLength(2)
  reads[1](Response.json({ id: 2 }))
  await advance(5400)
  expect(result.current.data?.id).toBe(2)
  expect(reads).toHaveLength(2)
  await advance(150)
  expect(reads).toHaveLength(3)
})

it('batches split UTF-8 frames, preserves pins and first appearance, and reconciles each id independently', async () => {
  const { feeds, result, rerender } = fixture()
  expect(feeds[0].path).toBe('/api/chats/chat/live/run')
  const bytes = new TextEncoder().encode(
    frame(1, 'run:one', 'продолжение') + frame(2, 'run:two', 'текст') + frame(3, 'run:tool', 'чтение') +
    frame(4, 'run:two', 'текст целиком') + frame(2, 'run:two', 'устарело') +
    frame(5, 'run:other', 'чужое', 'other') + frame(6, 'other:id', 'чужое') + '{"job":')
  const split = bytes.findIndex(b => b > 127) + 1
  feeds[0].stream.enqueue(bytes.slice(0, split))
  feeds[0].stream.enqueue(bytes.slice(split))
  feeds[0].stream.close()
  await advance(40)
  expect(result.current).toBe(history)
  await advance(30)
  expect(result.current?.messages.map(m => m.text)).toEqual(['продолжение', 'текст целиком', 'чтение'])
  expect(result.current?.messages[0]).toMatchObject({ pinned: true, streaming: true, preview: true })
  expect(result.current?.messages[1].preview).toBe(true)
  rerender({ ...history, live: { job: 'run', sequence: String(start + 1n) } })
  expect(result.current?.messages.map(m => m.text)).toEqual(['начало', 'текст целиком', 'чтение'])
  expect(result.current?.messages[0].preview).toBeFalsy()
  expect(result.current?.messages[1].preview).toBe(true)
  expect(feeds).toHaveLength(1)
  const final = { ...history, live: undefined }
  rerender(final)
  expect(result.current).toBe(final)
  await advance(1200)
  expect(feeds).toHaveLength(1)
})

it('keeps an image between earlier and later previews until saved history takes over', async () => {
  const { feeds, result, rerender } = fixture('shared')
  const id = '609ae98b-cb47-4dcf-af6d-ab6029d1c013'
  const image = {
    id: 'run:output:' + id, role: 'output', text: '',
    output: { id, kind: 'image', state: 'generating' },
  } as const
  const output = (seq: number, message: unknown) =>
    JSON.stringify({ job: 'run', sequence: String(start + BigInt(seq)), message }) + '\n'
  feeds[0].stream.enqueue(new TextEncoder().encode(
    frame(1, 'run:tool', 'read') + output(2, image) + frame(3, 'run:two', 'next') +
    output(4, { ...image, output: { ...image.output, state: 'ready', url: '/unverified' } }) +
    output(5, { ...image, id: 'run:output:other' })))
  await advance(100)
  expect(result.current?.messages.map(m => m.id)).toEqual(['run:one', 'run:tool', image.id, 'run:two'])
  expect(result.current?.messages[2]).toEqual({ ...image, preview: true })
  const saved = [history.messages[0], { id: 'run:tool', role: 'tool' as const, text: 'read' }, image]
  rerender({ ...history, messages: saved, live: { job: 'run', sequence: String(start + 2n) } })
  expect(result.current?.messages[2]).toBe(image)
  expect(result.current?.messages[3].text).toBe('next')
  expect(result.current?.messages).toHaveLength(4)
})

it('retains the last preview through reconnects and stops on hide, navigation and unmount', async () => {
  const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(false)
  const { feeds, result, rerender, unmount } = fixture()
  feeds[0].stream.enqueue(new TextEncoder().encode(frame(1, 'run:one', 'new')))
  await advance(100)
  feeds[0].stream.error(new Error('disconnected'))
  await advance(1100)
  expect(feeds).toHaveLength(2)
  expect(result.current?.messages[0].text).toBe('new')
  hidden.mockReturnValue(true)
  document.dispatchEvent(new Event('visibilitychange'))
  expect(feeds[1].signal.aborted).toBe(true)
  await advance(1200)
  expect(feeds).toHaveLength(2)
  hidden.mockReturnValue(false)
  document.dispatchEvent(new Event('visibilitychange'))
  const next = { ...history, chat: { ...history.chat, id: 'next' } }
  rerender(next)
  expect(result.current).toBe(next)
  expect(feeds[2].signal.aborted).toBe(true)
  expect(feeds[3].path).toBe('/api/chats/next/live/run')
  rerender({ ...next, live: { job: 'followup', sequence: '1' } })
  expect(feeds[3].signal.aborted).toBe(true)
  expect(feeds[4].path).toBe('/api/chats/next/live/followup')
  unmount()
  expect(feeds[4].signal.aborted).toBe(true)
})
