// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { api, authReply, outputFile, trustedOrigin } from '../src/api'

afterEach(() => vi.unstubAllGlobals())

const chat = '11eff415-8c28-4a63-bdaa-f968c80d51cf'
const job = '8d3035ae-4a71-47a3-b7eb-15f3f5b355bb'
const id = 'a4de9650-46f2-4f3d-af98-9401394e6dcb'
const path = `/api/chats/${chat}/outputs/${job}/${id}`

it('rejects foreign URLs, mismatched IDs, unpublished outputs and oversized files before fetching', async () => {
  const fetcher = vi.fn()
  vi.stubGlobal('fetch', fetcher)
  const output = { id, kind: 'file', state: 'ready', url: path } as const
  const signal = new AbortController().signal
  for (const url of [`https://other.test${path}`, path.replace(job, '..'), path.replace(chat, id),
    path.replace(id, chat), path + '?token=oops', path + '/other', '//example.org']) {
    await expect(outputFile(chat, { ...output, url }, signal)).rejects.toThrow()
  }
  await expect(outputFile(chat, { ...output, state: 'generating' }, signal)).rejects.toThrow()
  await expect(outputFile(chat, { ...output, sizeBytes: 32 * 1024 * 1024 + 1 }, signal)).rejects.toThrow()
  expect(fetcher).not.toHaveBeenCalled()
})

it('checks file size, blocks redirects and forces inert downloads for active content', async () => {
  const fetcher = vi.fn(async (_url: string, _init: RequestInit) => new Response('abc', { headers: { 'content-type': 'text/html' } }))
  vi.stubGlobal('fetch', fetcher)
  const file = { id, kind: 'file', state: 'ready', url: path, sizeBytes: 3 } as const
  const signal = new AbortController().signal
  expect((await outputFile(chat, file, signal)).type).toBe('application/octet-stream')
  expect(fetcher.mock.calls[0]).toMatchObject([path, { credentials: 'same-origin', cache: 'no-store', redirect: 'error' }])
  await expect(outputFile(chat, { ...file, sizeBytes: 4 }, signal)).rejects.toThrow()
})

it('accepts auth results only from the designated popup with matching origin and state', () => {
  const origin = 'https://core.test'
  const popup = window.open as unknown as Window
  const data = { type: 'hosty:app-auth-code', state: 's', code: 'code' }
  const event = { data, source: popup, origin } as MessageEvent
  expect(authReply(event, popup, origin, 's')).toBe('code')
  expect(authReply(event, window, origin, 's')).toBeNull()
  expect(authReply(event, popup, 'https://other.test', 's')).toBeNull()
  expect(authReply(event, popup, origin, 'another')).toBeNull()
})

it('rejects a foreign app, origin with a path, credentials, or non-HTTP scheme', () => {
  const config = { appId: 'haas.harness', coreOrigin: 'https://core.test/', protocol: 2 }
  expect(trustedOrigin(config)).toBe('https://core.test')
  expect(() => trustedOrigin({ ...config, appId: 'other' })).toThrow()
  for (const coreOrigin of ['https://a.test/p', 'http://user@example.com', 'data:text/plain,foo']) {
    expect(() => trustedOrigin({ ...config, coreOrigin })).toThrow()
  }
})

it('includes the CSRF marker and never follows redirects on mutations', async () => {
  const fetcher = vi.fn(async (_url: string, _init: RequestInit) => Response.json({ ok: true }))
  vi.stubGlobal('fetch', fetcher)
  for (const method of ['POST', 'DELETE', 'PUT', 'PATCH']) {
    await api('chats', method)
    const [url, init] = fetcher.mock.calls.at(-1)!
    expect(url).toBe('/api/chats')
    expect(new Headers(init.headers).get('x-harness-request')).toBe('1')
    expect(init).toMatchObject({ method, credentials: 'same-origin', redirect: 'error' })
  }
})
