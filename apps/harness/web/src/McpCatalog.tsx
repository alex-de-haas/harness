import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import { toast } from 'sonner'
import { api, HttpError, read, requestId, save } from './api'
import { useAction } from './data'
import { Badge } from './ui'

export type Mode = 'run' | 'ask' | 'disabled'
export type Tool = { name: string; description?: string; definition: string; group: string; mode?: Mode; isNew?: boolean }
export type Target = { id: string; name: string; key: string; identity: string; ready: boolean; tools?: Tool[]; limit?: string }
export type Access = { enabled: boolean; identity: string; rules: Record<string, { mode: Mode; definition: string }> }
export type Catalog = { revision: string; policy: { default: 'run' | 'ask'; targets: Record<string, Access> }; targets: Target[] }
export const workflow = 'harness:delegation'
export const profileWorkflow = 'harness:profiles'
export const isLocalWorkflow = (target: Target) => target.id === workflow || target.id === profileWorkflow
export type Change = { targetId: string; key: string; name: string; digest: string; mode: Mode }
type Approval = { id: string; approvalUrl: string }

function useCatalog(user: string, open: () => void) {
  const [data, setData] = useState<Catalog>()
  const [error, setError] = useState<Error>()
  const [loading, setLoading] = useState(false)
  const [pending, setPending] = useState<Approval>()
  const [count, setCount] = useState(0)
  const { busy, run } = useAction()
  const request = useRef<AbortController | null>(null)
  const attempt = useRef<{ payload: string; id: string } | null>(null)
  const shortcut = useRef(open)
  shortcut.current = open
  const announced = useRef<Set<string> | null>(null)

  // One shared snapshot for the badges and editor. Coalesce startup and opening settings.
  const refresh = useCallback(async (replace = false) => {
    if (request.current && !replace) return
    request.current?.abort()
    const controller = new AbortController()
    request.current = controller
    setLoading(true)
    try {
      const result = await api<Catalog>('mcp', 'GET', undefined, AbortSignal.any([controller.signal, AbortSignal.timeout(45_000)]))
      if (controller.signal.aborted) return
      const fresh = result.targets.filter(t => !isLocalWorkflow(t)).flatMap(t => t.tools?.filter(tool => tool.isNew) ?? [])
      setData(result)
      setError(undefined)
      setCount(fresh.length)
      const seen = announced.current ??= new Set(read('mcp-notified:' + user)?.split(',') ?? [])
      if (fresh.some(tool => !seen.has(tool.definition))) {
        for (const tool of fresh) seen.add(tool.definition)
        save('mcp-notified:' + user, [...seen].join(','))
        toast('Новые инструменты MCP · ' + fresh.length, {
          id: 'mcp-tools', description: 'Они отключены до подтверждения в Core.',
          action: { label: 'Посмотреть', onClick: () => shortcut.current() },
        })
      }
    } catch (reason) {
      if (!controller.signal.aborted) setError(reason as Error)
    } finally {
      if (controller === request.current) { request.current = null; setLoading(false) }
    }
  }, [user])
  useEffect(() => {
    void refresh()
    return () => { request.current?.abort(); request.current = null; toast.dismiss('mcp-tools') }
  }, [refresh])

  // Only watch an explicitly submitted review. Core isolates the popup, so popup.closed
  // is unreliable. Never treat focus, a closed window or a successful POST as consent.
  // Subscribe before the approval link is painted. A quick focus return from
  // a popup must not fall through to the next five-second background check.
  useLayoutEffect(() => {
    if (!pending) return
    const controller = new AbortController()
    let timer: number
    let checking = false
    const check = async () => {
      if (checking || document.hidden) return
      checking = true
      clearTimeout(timer)
      try {
        const { status } = await api<{ status: string }>('mcp/access/' + encodeURIComponent(pending.id),
          'GET', undefined, AbortSignal.any([controller.signal, AbortSignal.timeout(20_000)]))
        if (controller.signal.aborted) return
        if (status === 'pending' || status === 'executing') {
          timer = window.setTimeout(check, 5000)
          return
        }
        if (status === 'succeeded') toast.success('Core подтвердил изменения')
        else if (status === 'denied') toast('Изменения отменены')
        else toast.error('Core не применил изменения. Проверьте каталог и повторите попытку.')
        setPending(undefined)
        void refresh(true)
      } catch (reason) {
        if (controller.signal.aborted) return
        if (reason instanceof HttpError && [403, 404, 409, 410].includes(reason.status)) {
          setPending(undefined)
          void refresh(true)
          toast.error('Запрос в Core больше недоступен. Проверьте текущий доступ.')
        } else timer = window.setTimeout(check, 15_000)
      } finally { checking = false }
    }
    const expiry = window.setTimeout(() => {
      setPending(undefined)
      void refresh(true)
      toast('Срок подтверждения истёк. Проверьте текущий доступ.')
    }, 15 * 60_000)
    timer = window.setTimeout(check, 5000)
    window.addEventListener('focus', check)
    document.addEventListener('visibilitychange', check)
    return () => {
      clearTimeout(timer)
      clearTimeout(expiry)
      controller.abort()
      window.removeEventListener('focus', check)
      document.removeEventListener('visibilitychange', check)
    }
  }, [pending, refresh])

  const submit = (changes: Change[], submitted: () => void) => run(async () => {
    const payload = JSON.stringify(changes)
    const id = attempt.current?.payload === payload ? attempt.current.id : requestId()
    attempt.current = { payload, id }
    let popup: Window | null = null
    try { popup = window.open('about:blank', '_blank', 'popup,width=740,height=780') }
    catch { /* The confirmation link also works in a restricted embed. */ }
    try {
      if (popup) popup.opener = null
      const review = await api<Approval>('mcp/access', 'POST', { requestId: id, changes })
      const url = new URL(review.approvalUrl)
      if (!/^https?:$/.test(url.protocol) || url.username || url.password || !review.id)
        throw new Error('Не удалось получить ссылку на подтверждение Core.')
      attempt.current = null
      submitted()
      setPending(review)
      if (popup && !popup.closed) popup.location.replace(url.href)
    } catch (reason) {
      popup?.close()
      throw reason
    }
  })
  return { data, error, loading, refresh, submit, pending, busy, count }
}

const Directory = createContext<ReturnType<typeof useCatalog> | null>(null)
export function McpCatalog({ user, open, children }: { user: string; open: () => void; children: ReactNode }) {
  const catalog = useCatalog(user, open)
  return <Directory value={catalog}>{children}</Directory>
}
export function useMcpCatalog() { return useContext(Directory) }
export function McpBadge() {
  const count = useMcpCatalog()?.count
  return count ? <Badge className="ml-auto" variant="warning" title={'Новые инструменты MCP · ' + count} aria-hidden>{count}</Badge> : null
}
