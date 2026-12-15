import { useEffect, useRef } from 'react'
import { api, requestId } from './api'

type Peer = { appId: string; installationId: string; origins: string[] }
type Bootstrap = { version: number; coreOrigin: string; userId: string; app: Peer; peer?: Peer | null }
type Offer = { hostWindowId: string; generation: string; childNonce: string }
const capabilities = ['ui.composition.v1']

function uuid(value: unknown): value is string {
  return typeof value === 'string' && /^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/i.test(value)
}

function httpOrigin(value: string) {
  try { return /^https?:\/\//.test(value) && new URL(value).origin === value }
  catch { return false }
}

// Only the anonymous probe is public. Recheck the embedding app through
// the signed-in backend before sharing any identity, even after a frame reload.
export function connectShell(child: Window, userId: string) {
  const parent = child.parent
  if (!userId || parent === child || parent !== child.top) return
  let nonce = requestId()
  let route: string | null = null
  let pending: AbortController | undefined
  let verified: { origin: string; offer: Offer; own: Bootstrap; peer: Peer } | undefined
  let connected = false
  let reportRoute = false

  function probe() {
    if (!pending && !verified)
      parent.postMessage({ type: 'hosty:ui:probe', version: 1, versions: [1], childNonce: nonce, capabilities }, '*')
  }
  function reset() {
    pending?.abort()
    pending = verified = undefined
    connected = false
  }
  function send(fields: Record<string, string | string[]>) {
    if (verified) parent.postMessage({ version: 1, ...verified.offer, ...fields }, verified.origin)
  }
  function report() {
    if (!connected || !route) return
    // Shell matches readiness against its current route, including after a
    // reconnection while the user is looking at a different chat.
    if (reportRoute) send({ type: 'hosty:ui:route', route })
    send({ type: 'hosty:ui:surface-state', state: 'ready', route })
  }
  async function verify(origin: string, offer: Offer) {
    const controller = new AbortController()
    pending = controller
    try {
      const own = await api<Bootstrap>('ui/bootstrap?parentOrigin=' + encodeURIComponent(origin), 'GET', undefined,
        AbortSignal.any([controller.signal, AbortSignal.timeout(10_000)]))
      const { peer, app, coreOrigin } = own
      if (controller.signal.aborted || own.version !== 1 || own.userId !== userId || !httpOrigin(coreOrigin) ||
        app?.appId !== 'haas.harness' || !app.installationId || !peer?.appId || !peer.installationId ||
        !Array.isArray(peer.origins) || !peer.origins.includes(origin)) return
      verified = { origin, offer, own, peer }
      send({ type: 'hosty:ui:accept', coreOrigin, userId, appId: app.appId, installationId: app.installationId, capabilities })
    } catch { /* The chat remains usable when the host cannot be verified. */ }
    finally { if (pending === controller) pending = undefined }
  }
  function receive({ source, origin, data }: MessageEvent) {
    if (source !== parent || !httpOrigin(origin) || data?.version !== 1 ||
      !uuid(data.hostWindowId) || !uuid(data.generation)) return
    const { hostWindowId, generation, childNonce } = data
    if (data.type === 'hosty:ui:probe-request') {
      if (childNonce != null && childNonce !== nonce) return
      reset()
      nonce = requestId()
      probe()
      return
    }
    if (childNonce !== nonce) return
    if (data.type === 'hosty:ui:offer' && !pending && !verified)
      void verify(origin, { hostWindowId, generation, childNonce })
    if (data.type !== 'hosty:ui:connected' || !verified || origin !== verified.origin ||
      hostWindowId !== verified.offer.hostWindowId || generation !== verified.offer.generation) return
    connected = data.code == null && data.userId === userId && data.coreOrigin === verified.own.coreOrigin &&
      data.appId === verified.peer.appId && data.installationId === verified.peer.installationId
    reportRoute = Array.isArray(data.capabilities) && data.capabilities.includes(capabilities[0])
    report()
  }

  child.addEventListener('message', receive)
  probe()
  const retries = [200, 750, 1800].map(delay => child.setTimeout(probe, delay))
  return {
    show(chat: string | null, compact: boolean) {
      // Never forward the URL, fragment, draft, or chat title.
      route = chat === null ? null : (compact ? '/assistant' : '/') + (chat ? '?chat=' + encodeURIComponent(chat) : '')
      report()
    },
    dispose() {
      if (connected) send({ type: 'hosty:ui:auth-required' })
      child.removeEventListener('message', receive)
      retries.forEach(timer => child.clearTimeout(timer))
      reset()
    },
  }
}

export function useShellReadiness(user: string, chat: string | null, compact: boolean) {
  const bridge = useRef<ReturnType<typeof connectShell>>(undefined)
  useEffect(() => {
    const connection = connectShell(window, user)
    bridge.current = connection
    return () => connection?.dispose()
  }, [user])
  useEffect(() => bridge.current?.show(chat, compact), [user, chat, compact])
}
