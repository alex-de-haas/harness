import { sha256 } from '@noble/hashes/sha2.js'
import type { Message, RunOutput } from './model'

export class HttpError extends Error {
  constructor(public status: number, message: string) { super(message) }
}

export function read(key: string) {
  try { return sessionStorage.getItem('harness:' + key) }
  catch { return null }
}

export function save(key: string, value: string | null) {
  try {
    if (value === null) sessionStorage.removeItem('harness:' + key)
    else sessionStorage.setItem('harness:' + key, value)
  } catch { /* Restricted embedded storage. In-memory state still works. */ }
}

let grant = window.self !== window.top ? read('session') : null
export function forget() {
  grant = null
  save('session', null)
}

async function request(path: string, method: string, body?: unknown, signal?: AbortSignal, accept = 'application/json') {
  const headers = new Headers({ Accept: accept })
  if (grant) headers.set('Authorization', 'Bearer ' + grant)
  if (method !== 'GET') headers.set('X-Harness-Request', '1')
  if (body !== undefined) headers.set('Content-Type', body instanceof Blob ? body.type || 'application/octet-stream' : 'application/json')
  let result: Response
  try {
    result = await fetch('/api/' + path, {
      method, headers, signal: signal ?? AbortSignal.timeout(45_000),
      body: body instanceof Blob ? body : JSON.stringify(body), credentials: 'same-origin', cache: 'no-store', redirect: 'error',
    })
  } catch {
    throw new Error('Нет связи с Harness. Проверьте подключение и повторите попытку.')
  }
  if (!result.ok) {
    const data = await result.json().catch(() => null)
    const revoked = result.status === 403 && result.headers.get('x-harness-access') === 'revoked'
    if (result.status === 401 || revoked) {
      forget()
      if (!path.startsWith('auth/')) window.dispatchEvent(new CustomEvent('harness:expired', { detail: { revoked } }))
    }
    const fallback = result.status === 403 ? 'Доступ разрешён только администратору.' : 'Ошибка запроса ' + result.status
    throw new HttpError(result.status, typeof data?.error === 'string' ? data.error : fallback)
  }
  return result
}

export async function api<T = void>(path: string, method = 'GET', body?: unknown, signal?: AbortSignal): Promise<T> {
  const result = await request(path, method, body, signal)
  const data = await result.json().catch(() => null)
  if (!data && result.status !== 204) throw new Error('Некорректный ответ Harness.')
  return data
}

export async function takeQueuedMessage(chatPath: string, job: string, editId: string) {
  const path = chatPath + '/queue/' + encodeURIComponent(job) + '/edit'
  const body = { requestId: editId }
  try {
    await api(path, 'POST', body)
  } catch (error) {
    if (error instanceof HttpError && error.status < 500) throw error
    // The first attempt may already have released the files and removed the row.
    await api(path, 'POST', body)
  }
}

export function sidebarEvents(signal: AbortSignal) {
  return request('sidebar/events', 'GET', undefined, signal, 'text/event-stream')
}

// A frame is a full message, not a delta. Ignore a torn final line and
// let the next history poll reconcile it, without committing partial text.
export async function* liveUpdates(chat: string, job: string, signal: AbortSignal, opened: (headers: Headers) => void) {
  if (!/^[\w-]+$/.test(chat) || !/^[\w-]+$/.test(job)) return
  const type = 'application/x-ndjson'
  const reply = await request(`chats/${chat}/live/${job}`, 'GET', undefined, signal, type)
  if (!reply.body || reply.headers.get('content-type')?.split(';')[0].trim() !== type) {
    await reply.body?.cancel()
    return
  }
  opened(reply.headers)
  const reader = reply.body.getReader()
  const decoder = new TextDecoder('utf-8', { fatal: true })
  let remainder = ''
  try {
    while (!signal.aborted) {
      const { done, value } = await reader.read()
      if (done) return
      const lines = (remainder + decoder.decode(value, { stream: true })).split('\n')
      remainder = lines.pop()!
      if (remainder.length > 2 * 1024 * 1024) return
      for (const line of lines) {
        if (!line.trim()) continue
        const frame = JSON.parse(line)
        const message: Message = frame.message
        if (frame.job === job && typeof frame.sequence === 'string' && /^\d{1,20}$/.test(frame.sequence)
          && (message?.job == null || message.job === job)
          && typeof message?.id === 'string' && message.id.startsWith(job + ':')
          && typeof message.text === 'string'
          && (['assistant', 'tool', 'system'].includes(message.role) ||
            (message.role === 'output' && message.output?.kind === 'image' && message.output.state === 'generating'
              && resourceId.test(message.output.id) && message.id === job + ':output:' + message.output.id)))
          yield { sequence: BigInt(frame.sequence), message }
      }
    }
  } finally { await reader.cancel().catch(() => {}) }
}

export async function speech(text: string, binding: string, signal: AbortSignal) {
  const response = await request('inputs/speech', 'POST', { text, binding }, signal, 'audio/pcm')
  return new Int16Array(await response.arrayBuffer())
}

const uuid = '[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}'
const outputRoute = new RegExp(`^/api/chats/(${uuid})/outputs/${uuid}/(${uuid})$`)
const maxBytes = 32 * 1024 * 1024

// Embedded assistants may rely on a bearer grant. Only send it to the
// current chat's output resource, never to URLs found in assistant text.
export async function outputFile(chatId: string, output: RunOutput, signal: AbortSignal) {
  const match = output.url?.match(outputRoute)
  if (!match || match[1] !== chatId || match[2] !== output.id || output.state !== 'ready')
    throw new Error('Некорректная ссылка на файл.')
  return downloadResource(match[0].slice(5), output.sizeBytes, signal)
}

const resourceId = new RegExp('^' + uuid + '$')
export async function attachmentFile(chat: string, job: string, file: { id: string; sizeBytes: number }) {
  if (![chat, job, file.id].every(s => resourceId.test(s))) throw new Error('Некорректная ссылка на вложение.')
  return downloadResource('chats/' + chat + '/inputs/' + job + '/' + file.id, file.sizeBytes, AbortSignal.timeout(60000))
}

async function downloadResource(path: string, size: number | null | undefined, signal: AbortSignal) {
  if ((size ?? 0) > maxBytes) throw new Error('Файл слишком большой.')
  const reply = await request(path, 'GET', undefined,
    AbortSignal.any([signal, AbortSignal.timeout(60_000)]), 'application/octet-stream')
  if (Number(reply.headers.get('content-length')) > maxBytes) {
    await reply.body?.cancel()
    throw new Error('Файл слишком большой.')
  }
  const blob = await reply.blob().catch(() => null)
  if (!blob || blob.size > maxBytes || (size != null && blob.size !== size))
    throw new Error('Не удалось получить файл целиком.')
  // An arbitrary document (including SVG or HTML) must never be navigable
  // as an active document in Harness's origin via its object URL.
  return blob.slice(0, blob.size, 'application/octet-stream')
}

export function requestId() {
  if (crypto.randomUUID) return crypto.randomUUID()
  // HTTP on private LANs may not expose randomUUID.
  const bytes = crypto.getRandomValues(new Uint8Array(16))
  bytes[6] = (bytes[6] & 15) | 64
  bytes[8] = (bytes[8] & 63) | 128
  const hex = toHex(bytes)
  return [hex.slice(0,8), hex.slice(8,12), hex.slice(12,16), hex.slice(16,20), hex.slice(20)].join('-')
}

function toHex(bytes: Uint8Array) {
  return Array.from(bytes, b => b.toString(16).padStart(2, '0')).join('')
}
function base64Url(bytes: Uint8Array) {
  return btoa(String.fromCharCode(...bytes)).replaceAll('+', '-').replaceAll('/', '_').replace(/=+$/, '')
}

type CoreConfig = { appId: string; coreOrigin: string; protocol: number }

export function trustedOrigin({ appId, coreOrigin, protocol }: CoreConfig) {
  const url = new URL(coreOrigin)
  if (appId !== 'haas.harness' || protocol !== 2 || !/^https?:$/.test(url.protocol) || url.href !== url.origin + '/') {
    throw new Error('Некорректная конфигурация входа Core.')
  }
  return url.origin
}

export function authReply(event: MessageEvent, popup: Window, origin: string, state: string) {
  const data = event.data
  if (event.source !== popup || event.origin !== origin || data?.type !== 'hosty:app-auth-code' || data.state !== state)
    return null
  return typeof data.code === 'string' && data.code.length <= 4096 && !data.error ? data.code : ''
}

// Core sign-in intent v2. Never accept a token or an origin from an embedder.
export async function login() {
  const opened = window.open('about:blank', '_blank', 'popup,width=540,height=720')
  if (!opened) throw new Error('Разрешите всплывающие окна для входа.')
  const popup = opened
  const state = toHex(crypto.getRandomValues(new Uint8Array(32)))
  const codeVerifier = base64Url(crypto.getRandomValues(new Uint8Array(32)))
  let code: string
  try {
    const config = await api<CoreConfig>('config')
    const origin = trustedOrigin(config)
    const form = popup.document.createElement('form')
    form.method = 'POST'
    form.action = origin + '/api/apps/' + encodeURIComponent(config.appId) + '/sign-in-intent'
    for (const [name, value] of Object.entries({
      state, codeChallenge: base64Url(sha256(new TextEncoder().encode(codeVerifier))),
      codeChallengeMethod: 'S256', responseMode: 'web_message',
      redirectUri: window.location.origin + '/?state=' + state,
    })) {
      const field = popup.document.createElement('input')
      field.type = 'hidden'
      field.name = name
      field.value = value
      form.appendChild(field)
    }
    popup.document.body.appendChild(form)
    code = await new Promise<string>((resolve, reject) => {
      const start = Date.now()
      const timer = window.setInterval(() => {
        if (popup.closed || Date.now() - start > 300_000) finish('')
      }, 500)
      function finish(value: string) {
        clearInterval(timer)
        window.removeEventListener('message', receive)
        if (value) resolve(value)
        else reject(new Error('Вход не завершён. Повторите попытку.'))
      }
      function receive(event: MessageEvent) {
        const value = authReply(event, popup, origin, state)
        if (value !== null) finish(value)
      }
      window.addEventListener('message', receive)
      try { form.submit() } catch { finish('') }
    })
  } finally { popup.close() }
  const session = await api<{accessToken: string}>('auth/exchange', 'POST', { code, codeVerifier })
  if (window.self !== window.top && session.accessToken) {
    grant = session.accessToken
    save('session', grant)
  }
}
