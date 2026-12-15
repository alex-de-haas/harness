import { useEffect, useMemo, useState } from 'react'
import { ArrowUpRight, GitMerge, GitPullRequest, GitPullRequestClosed, GitPullRequestDraft, MessageSquare, RefreshCw, Search } from 'lucide-react'
import { api } from './api'
import { useAction, useData } from './data'
import { Button, IconButton, Loading, Retry, cn } from './ui'
import { pullRows, statuses, type PullPage, type PullRow, type PullStatus } from './pulls'
import type { Workspace } from './workspaces'

const tones = {
  merged: 'text-violet-600 [.dark_&]:text-violet-400',
  closed: 'text-muted', draft: 'text-muted', unknown: 'text-muted',
  failed: 'text-danger', changes: 'text-danger', conflict: 'text-danger',
  pending: 'text-blue-600 [.dark_&]:text-blue-400', cancelled: 'text-caution',
  open: 'text-active', review: 'text-active', approved: 'text-active', passed: 'text-active',
} satisfies Record<PullStatus, string>

export function PullTitle({ row }: { row: PullRow }) {
  const Icon = row.status === 'merged' ? GitMerge : row.status === 'draft' ? GitPullRequestDraft
    : row.status === 'closed' ? GitPullRequestClosed : GitPullRequest
  const label = <>{row.title}{row.number && <span className="ml-1.5 font-normal text-muted">#{row.number}</span>}</>
  return <div className="flex items-start gap-2 font-medium wrap-anywhere">
    <Icon className={cn('mt-0.5', tones[row.status])} />
    {row.href ? <a href={row.href} target="_blank" rel="noopener noreferrer" className="hover:underline">{label}</a> : <span>{label}</span>}
  </div>
}

export function PullState({ row, compact }: { row: PullRow; compact?: boolean }) {
  return <div className={cn('flex flex-col gap-0.5', compact && 'ml-6 flex-row flex-wrap text-xs')}>
    <span className={tones[row.status]}>{statuses[row.status]}</span>
    {row.ci && <span className="text-muted">{compact && ' · '}{row.ci}</span>}
  </div>
}

// Each cursor belongs to a short-lived Core snapshot. On renewal fetch its
// first page and follow only its own cursors, up to the user's visible depth.
function usePulls() {
  const [depth, setDepth] = useState(1)
  const [revision, bump] = useState(0)
  const [page, setPage] = useState<PullPage>()
  const [error, fail] = useState<Error>()
  const [loading, setLoading] = useState(false)
  const refresh = () => bump(old => old + 1)
  useEffect(() => {
    const controller = new AbortController()
    let timer: number
    const watch = async () => {
      if (document.hidden || controller.signal.aborted) return
      try {
        const event = await api<{ changed: boolean }>('pulls/events', 'GET', undefined,
          AbortSignal.any([controller.signal, AbortSignal.timeout(60_000)]))
        if (!controller.signal.aborted) timer = window.setTimeout(load, event.changed ? 700 : 2500)
      } catch {
        if (!controller.signal.aborted) timer = window.setTimeout(load, 30_000)
      }
    }
    const load = async () => {
      if (document.hidden) return
      setLoading(true)
      try {
        const first = await api<PullPage>('pulls', 'GET', undefined,
          AbortSignal.any([controller.signal, AbortSignal.timeout(30_000)]))
        for (let i = 1; i < depth && first.cursor; i++) {
          const next = await api<PullPage>('pulls?cursor=' + encodeURIComponent(first.cursor), 'GET', undefined,
            AbortSignal.any([controller.signal, AbortSignal.timeout(30_000)]))
          first.items.push(...next.items)
          first.cursor = next.cursor
        }
        if (!controller.signal.aborted) {
          setPage(first)
          fail(undefined)
          void watch()
        }
      } catch (reason) {
        if (!controller.signal.aborted) {
          fail(reason as Error)
          timer = window.setTimeout(load, 30_000)
        }
      } finally {
        if (!controller.signal.aborted) setLoading(false)
      }
    }
    void load()
    const visible = () => {
      if (!document.hidden) refresh()
      else { controller.abort(); window.clearTimeout(timer) }
    }
    document.addEventListener('visibilitychange', visible)
    window.addEventListener('online', visible)
    return () => {
      controller.abort()
      window.clearTimeout(timer)
      document.removeEventListener('visibilitychange', visible)
      window.removeEventListener('online', visible)
    }
  }, [depth, revision])
  return { page, error, refresh, loading, more: () => setDepth(n => n + 1) }
}

export function PullRequests({ areas, open, onCount }: {
  areas: Workspace[]; open: (id: string) => void; onCount: (count?: number) => void
}) {
  const { page, error, refresh, loading, more } = usePulls()
  const { busy, run } = useAction()
  const [all, showAll] = useState(false)
  const [hideBot, setHideBot] = useState(false)
  const [search, setSearch] = useState('')
  const [status, setStatus] = useState('')
  const [repo, setRepo] = useState('')
  // Only the history tab needs observations for closed PRs. Open rows can
  // use the inexpensive URL bindings returned with the first page.
  const history = useData<Pick<PullPage, 'linked' | 'linkedUnavailable'>>(all && page?.hasHistory ? 'pulls/linked' : null)
  const refreshHistory = history.refresh
  useEffect(() => {
    if (page?.hasHistory) refreshHistory()
  }, [page, refreshHistory])
  const rows = useMemo(() => {
    if (!page) return []
    return pullRows(history.data ? { ...page, linked: history.data.linked } : page, areas)
  }, [page, history.data, areas])
  const openCount = rows.filter(row => row.open).length
  useEffect(() => {
    if (page) onCount(page.cursor ? undefined : openCount)
  }, [page, openCount, onCount])
  const repositories = [...new Set(rows.map(row => row.repository).filter(Boolean))].sort()
  const term = search.trim().toLowerCase()
  const visible = rows.filter(row => (all || row.open) && (!repo || row.repository === repo)
    && (!status || row.status === status) && !(hideBot && /^dependabot(?:\[bot\])?$/i.test(row.author))
    && (!term || [row.title, '#' + row.number, row.author].some(value => value.toLowerCase().includes(term))))
  const partial = page?.receipt?.completeness === 'partial'
  return <section aria-label="Pull requests" className="min-h-0 flex-1 overflow-y-auto bg-panel px-3 py-5 sm:p-7">
    <div className="@container mx-auto max-w-6xl space-y-4">
      <div className="grid grid-cols-2 items-center gap-2 @4xl:grid-cols-[auto_minmax(260px,1fr)_21%_21%_2rem]">
        <div className="col-start-1 col-end-3 row-start-1 flex w-fit rounded-lg border bg-soft p-0.5 @4xl:col-end-2">
          {[false, true].map(mode => <Button key={String(mode)} variant="ghost" size="sm"
            aria-pressed={mode === all} onClick={() => {
              showAll(mode)
              if (!mode && ['closed', 'merged', 'unknown'].includes(status)) setStatus('')
            }}
            className={cn('gap-2', mode === all && 'bg-paper text-ink shadow-sm')}>
            {mode ? 'Все' : 'Открытые'}
            {page && <span className="text-xs text-muted">{mode ? rows.length : openCount}{page.cursor && '+'}</span>}
          </Button>)}
        </div>
        <div className="relative col-span-full @4xl:col-span-1">
          <Search className="absolute top-1/2 left-3 -translate-y-1/2 text-muted" />
          <input type="search" className="pl-9" aria-label="Поиск pull requests" placeholder="Название, номер или автор"
            value={search} onChange={event => setSearch(event.target.value)} />
        </div>
        <select className="truncate" value={repo} aria-label="Репозиторий"
          onChange={event => setRepo(event.target.value)}>
          <option value="">Все репозитории</option>
          {repo && !repositories.includes(repo) && <option>{repo}</option>}
          {repositories.map(name => <option key={name}>{name}</option>)}
        </select>
        <select className="truncate" value={status} aria-label="Состояние"
          onChange={event => setStatus(event.target.value)}>
          <option value="">Все состояния</option>
          {Object.entries(statuses).map(([id, name]) =>
            <option key={id} value={id} disabled={!all && ['closed', 'merged', 'unknown'].includes(id)}>{name}</option>)}
        </select>
        <IconButton className="col-start-2 row-start-1 justify-self-end @4xl:col-start-5"
          title="Обновить pull requests" disabled={busy || loading} onClick={() => run(async () => {
          await api('pulls/refresh', 'POST', {})
          refresh()
        })}><RefreshCw className={busy || loading ? 'motion-safe:animate-spin' : ''} /></IconButton>
      </div>
      <div className="flex flex-wrap items-center gap-3 text-sm text-muted">
        <label className="flex items-center gap-2">
          <input type="checkbox" checked={hideBot} onChange={event => setHideBot(event.target.checked)} />
          Скрыть Dependabot
        </label>
        {partial && <span className="text-caution">Данные получены не из всех репозиториев</span>}
        {page?.linkedUnavailable && <span className="text-caution">Связи с рабочими областями недоступны</span>}
        {history.data?.linkedUnavailable && <span className="text-caution">История PR получена не полностью</span>}
        {all && page?.hasHistory && !history.data && !history.error && <span>Загружаем историю PR…</span>}
        {page?.receipt?.freshness === 'refreshing' && <span>Обновляем статусы…</span>}
        {page?.cursor && <span>Фильтры применены к загруженным PR</span>}
      </div>
      {error && <Retry error={error} refresh={refresh} />}
      {history.error && <Retry error={history.error} refresh={refreshHistory} />}
      {!page && !error && <Loading />}
      {page && <div className="@container overflow-hidden rounded-xl border bg-paper">
        <div className="hidden grid-cols-[2fr_1fr_1fr] gap-3 bg-soft px-5 py-2.5 font-medium text-muted @2xl:grid">
          <span className="pl-6">Pull request</span><span>Состояние</span><span>Рабочая область</span>
        </div>
        {visible.map(row => <article key={row.href ?? row.repository + '#' + row.number}
          className="grid items-center gap-2 border-t px-4 py-3 first-of-type:border-t-0 @2xl:grid-cols-[2fr_1fr_1fr] @2xl:gap-3 @2xl:px-5">
          <div className="min-w-0">
            <PullTitle row={row} />
            <p className="mt-1 ml-6 text-[13px] wrap-anywhere text-muted">
              <span className="font-mono text-xs">{row.repository}</span>{row.author && ' · ' + row.author}
              {!!row.comments && <span className="ml-2 inline-flex items-center gap-1 border-l pl-2 align-middle">
                <MessageSquare className="size-3" />{row.comments}
              </span>}
            </p>
          </div>
          <div className="ml-6 @2xl:ml-0"><PullState row={row} /></div>
          <div className="ml-6 space-y-1 text-[13px] @2xl:ml-0">
            {row.workspaces.map(area => <button key={area.id} className="flex items-center gap-1 text-left wrap-anywhere text-blue-600 hover:underline [.dark_&]:text-blue-400"
              onClick={() => open(area.id)}>{area.title}<ArrowUpRight className="size-3.5" /></button>)}
            {!row.workspaces.length && <span className="text-muted">{page.linkedUnavailable ? 'Нет данных' : 'Не привязан'}</span>}
          </div>
        </article>)}
        {!visible.length && <p className="p-8 text-center text-muted">Подходящих pull requests нет</p>}
      </div>}
      {page?.cursor && <Button variant="outline" disabled={loading} onClick={more}>Показать ещё</Button>}
    </div>
  </section>
}
