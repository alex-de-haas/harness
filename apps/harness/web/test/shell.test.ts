// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { connectShell } from '../src/shell'

const origin = 'https://shell.test:8204'
const coreOrigin = 'https://core.test'
const app = { appId: 'haas.harness', installationId: 'harness-1' }
const host = { appId: 'shell', installationId: 'shell-1' }
const bootstrap = { version: 1, userId: 'alice', app, peer: { ...host, origins: [origin] }, coreOrigin }
const identity = { coreOrigin, userId: 'alice' }
const capabilities = ['ui.composition.v1']
let connection: ReturnType<typeof connectShell>

function frame(doc = document) {
  const iframe = doc.createElement('iframe')
  doc.body.append(iframe)
  return iframe.contentWindow!
}

function start() {
  const child = frame()
  const post = vi.spyOn(child.parent, 'postMessage').mockImplementation(() => {})
  const fetcher = vi.fn(async (_url: string, _init: RequestInit) => Response.json(bootstrap))
  vi.stubGlobal('fetch', fetcher)
  connection = connectShell(child, 'alice')!
  const envelope = () => ({
    version: 1, hostWindowId: crypto.randomUUID(), generation: crypto.randomUUID(),
    childNonce: post.mock.calls.at(-1)![0].childNonce,
  })
  const offer = envelope()
  function message(type: string, data = {}, from = origin, source = child.parent) {
    child.dispatchEvent(new MessageEvent('message', {
      source, origin: from, data: { type: 'hosty:ui:' + type, ...offer, ...data },
    }))
  }
  return { post, fetcher, child, message, offer, envelope, bridge: connection }
}

afterEach(() => {
  connection?.dispose()
  document.body.replaceChildren()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

it('stays silent standalone, when signed out and below a nested embedder', () => {
  expect(connectShell(window, 'alice')).toBeUndefined()
  const child = frame()
  expect(connectShell(child, '')).toBeUndefined()
  expect(connectShell(frame(child.document), 'alice')).toBeUndefined()
})

it('reports only a rendered route after verifying both installations and the user', async () => {
  const { post, fetcher, child, message, offer, bridge } = start()
  expect(post.mock.calls).toEqual([[{
    type: 'hosty:ui:probe', version: 1, versions: [1], capabilities, childNonce: expect.stringMatching(/^[\da-f-]{36}$/),
  }, '*']])
  message('offer', {}, origin, child)
  message('offer', {}, 'null')
  message('offer', { generation: 'not-an-id' })
  message('offer', { childNonce: crypto.randomUUID() })
  message('offer', { version: 2 })
  expect(fetcher).not.toHaveBeenCalled()

  message('offer')
  message('offer')
  expect(fetcher).toHaveBeenCalledExactlyOnceWith('/api/ui/bootstrap?parentOrigin=' + encodeURIComponent(origin),
    expect.objectContaining({ method: 'GET', credentials: 'same-origin' }))
  await vi.waitFor(() => expect(post).toHaveBeenCalledTimes(2))
  expect(post).toHaveBeenLastCalledWith({ type: 'hosty:ui:accept', ...offer, ...identity, ...app, capabilities }, origin)
  message('connected', { ...identity, ...host, installationId: 'other' })
  bridge.show('first', true)
  expect(post).toHaveBeenCalledTimes(2)
  bridge.show(null, true)
  message('connected', { ...identity, ...host })
  expect(post).toHaveBeenCalledTimes(2)
  bridge.show('visible', true)
  expect(post).toHaveBeenLastCalledWith({
    type: 'hosty:ui:surface-state', ...offer, state: 'ready', route: '/assistant?chat=visible',
  }, origin)
})

it('reports local navigation before readiness and withdraws readiness on logout', async () => {
  const { post, message, offer, bridge } = start()
  message('offer')
  await vi.waitFor(() => expect(post).toHaveBeenCalledTimes(2))
  message('connected', { ...identity, ...host, capabilities })
  bridge.show('', true)
  bridge.show('next', true)
  const route = '/assistant?chat=next'
  expect(post.mock.calls.slice(-2)).toEqual([
    [{ ...offer, type: 'hosty:ui:route', route }, origin],
    [{ ...offer, type: 'hosty:ui:surface-state', state: 'ready', route }, origin],
  ])
  bridge.dispose()
  expect(post).toHaveBeenLastCalledWith({ ...offer, type: 'hosty:ui:auth-required' }, origin)
})

it.each([
  { userId: 'bob' },
  { app: { ...app, appId: 'other' } },
  { peer: { ...host, origins: ['https://elsewhere.test'] } },
  { peer: null },
])('does not disclose the user when bootstrap rejects the parent or actor (%j)', async mismatch => {
  const { message, post, fetcher, bridge } = start()
  fetcher.mockResolvedValueOnce(Response.json({ ...bootstrap, ...mismatch }))
  message('offer')
  await new Promise(resolve => setTimeout(resolve, 0))
  bridge.show('visible', true)
  message('connected', { ...identity, ...host })
  expect(post).toHaveBeenCalledTimes(1)
})

it('retires old offers on a fresh probe and ignores late replies and disposed frames', async () => {
  const { post, message, envelope, fetcher, bridge } = start()
  bridge.show('', false)
  let release!: (response: Response) => void
  fetcher.mockReturnValueOnce(new Promise(resolve => { release = resolve }))
  message('offer')
  message('probe-request', { childNonce: null })
  expect(fetcher.mock.calls[0][1].signal?.aborted).toBe(true)
  const fresh = envelope()
  release(Response.json(bootstrap))
  message('offer', fresh)
  await vi.waitFor(() => expect(post).toHaveBeenCalledTimes(3))
  expect(post).toHaveBeenLastCalledWith({ type: 'hosty:ui:accept', ...fresh, ...identity, ...app, capabilities }, origin)
  message('connected', { ...identity, ...host })
  message('connected', { ...fresh, ...identity, ...host }, 'https://other.test')
  expect(post).toHaveBeenCalledTimes(3)
  message('connected', { ...fresh, ...identity, ...host })
  expect(post).toHaveBeenLastCalledWith({
    type: 'hosty:ui:surface-state', ...fresh, state: 'ready', route: '/',
  }, origin)
  bridge.dispose()
  message('probe-request', { childNonce: null })
  expect(post).toHaveBeenCalledTimes(5)
})
