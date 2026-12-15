import { useEffect, useState } from 'react'
import { api } from './api'
import { cn } from './ui'

export type Metrics = {
  used: number | null
  max: number | null
  estimated: boolean
  asOf?: string | null
  stale?: boolean
}
type Quota = {
  rows: { label: string; remaining: number; unit: string; reset?: string | null }[]
  stale?: boolean
  unavailable?: boolean
}

export function count(n: number) {
  return n.toLocaleString('ru', { maximumFractionDigits: 1 })
}

export function contextValue(context?: Metrics | null) {
  if (context?.used == null) return null
  const used = count(context.used)
  const mark = context.estimated ? '≈' : ''
  const percent = context.max ? Math.round(context.used / context.max * 100) : null
  return {
    text: mark + (percent == null ? used : percent + '%'),
    label: mark + used + (context.max ? ' из ' + count(context.max) : '') + ' ток.',
    warning: percent != null && percent >= 85,
  }
}

export function UsageIndicator({ chatId, connectionId, metrics }: {
  chatId?: string; connectionId?: string; metrics?: Metrics | null
}) {
  const path = chatId && metrics
    ? 'chats/' + encodeURIComponent(chatId) + '/usage?selection=' + encodeURIComponent(connectionId ?? '') : null
  const [snapshot, setSnapshot] = useState<{ path: string; quota: Quota }>()
  useEffect(() => {
    if (!path) return
    const controller = new AbortController()
    let next = 0
    const update = () => {
      if (document.hidden || Date.now() < next) return
      next = Date.now() + 120_000
      void api<Quota>(path, 'GET', undefined, AbortSignal.any([controller.signal, AbortSignal.timeout(16_000)]))
        .then(quota => { if (!controller.signal.aborted) setSnapshot({ path, quota }) })
        .catch(() => { if (!controller.signal.aborted) setSnapshot(undefined) })
    }
    update()
    const timer = window.setInterval(update, 120_000)
    document.addEventListener('visibilitychange', update)
    return () => {
      controller.abort()
      window.clearInterval(timer)
      document.removeEventListener('visibilitychange', update)
    }
  }, [path])
  const data = snapshot?.path === path ? snapshot?.quota : undefined
  const value = contextValue(metrics)
  const quota = data?.rows?.find(row => row.unit === '%') ?? data?.rows?.[0]
  if (!value && !quota) return null
  const tooltip = data?.rows?.map(row => {
    const reset = row.reset ? Date.parse(row.reset) : NaN
    return row.label + ' · осталось ' + count(row.remaining) + row.unit +
      (Number.isFinite(reset) ? ' · сброс ' + new Date(reset).toLocaleString('ru') : '')
  }).join('\n')
  return <span className="ml-auto inline-flex flex-wrap justify-end gap-x-3 text-xs text-muted tabular-nums">
    {value && <span className={cn('inline-flex items-center gap-1', value.warning && 'text-caution')}
      title={value.label + (metrics?.stale ? ' · последние известные данные' : '')}>
      {metrics?.max && <span className="size-3 rounded-full border border-line"
        style={{background:'conic-gradient(currentColor ' + Math.min(100, (metrics.used ?? 0) * 100 / metrics.max) + '%,var(--color-line) 0)',mask:'radial-gradient(transparent 40%,black 42%)'}} />}
      Контекст {value.text}{metrics?.stale && '*'}
    </span>}
    {quota && <span title={(data?.stale ? 'Последние известные данные\n' : '') + tooltip}
      className={cn(quota.unit === '%' && quota.remaining <= 10 && 'text-caution')}>
      Осталось {count(quota.remaining)}{quota.unit}{data?.stale && '*'}
    </span>}
  </span>
}
