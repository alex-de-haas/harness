// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { api, authReply, trustedOrigin } from '../src/api'

afterEach(() => vi.unstubAllGlobals())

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
