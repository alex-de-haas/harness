import { useEffect, useMemo, useState } from 'react'
import { ArrowUpRight, ChevronDown, GitMerge, GitPullRequest, GitPullRequestClosed, GitPullRequestDraft, MessageSquare, RefreshCw, Search } from 'lucide-react'
import { api } from './api'
import { useAction, useData } from './data'
import { Button, IconButton, Loading, Retry, cn } from './ui'
import { pullRows, statuses, type PullPage, type PullRow, type PullStatus } from './pulls'
import type { Workspace } from './workspaces'

const tones = {
  merged: 'text-violet-600 [.dark_&]:text-violet-400',
  closed: 'text-muted', draft: 'text-muted', unknown: 'text-muted',
  failed: 'text-danger', changes: 'text-danger', conflict: 'text-danger',
  pending: 'text-link', cancelled: 'text-caution',
  open: 'text-active', review: 'text-active', approved: 'text-active', passed: 'text-active',
} satisfies Record<PullStatus, string>

export function PullIcon({ row }: { row: PullRow }) {
  const Icon = row.status === 'merged' ? GitMerge : row.status === 'draft' ? GitPullRequestDraft
    : row.status === 'closed' ? GitPullRequestClosed : GitPullRequest
  return <Icon className={tones[row.status]} aria-label={statuses[row.status]} />
}

export function PullTitle({ row }: { row: PullRow }) {
  const label = <><span>{row.title}</span>{row.number && <code>#{row.number}</code>}</>
  return <div className="pull-title">
    <PullIcon row={row} />
    {row.href ? <a href={row.href} target="_blank" rel="noopener noreferrer">{label}</a> : <span>{label}</span>}
  </div>
}

export function PullState({ row, compact }: { row: PullRow; compact?: boolean }) {
  return <div className={cn('pull-state', compact && 'compact')}>
    <span className={tones[row.status]}>{statuses[row.status]}</span>
    {row.ci && <small className="text-muted">{compact && ' · '}{row.ci}</small>}
    {compact && !!row.comments && <span className="ml-auto flex items-center gap-1 text-muted">
      <MessageSquare className="size-3" />{row.comments}
    </span>}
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
  const [received, setReceived] = useState('')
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
          setReceived(new Date().toLocaleTimeString('ru', { hour: '2-digit', minute: '2-digit' }))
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
  return { page, error, refresh, loading, received, more: () => setDepth(n => n + 1) }
}

export function PullRequests({ areas, open, onCount }: {
  areas: Workspace[]; open: (id: string) => void; onCount: (count?: number) => void
}) {
  const { page, error, refresh, loading, received, more } = usePulls()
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
  const filtered = !!(term || status || repo || hideBot)
  const matches = rows.filter(row => (!repo || row.repository === repo)
    && (!status || row.status === status) && !(hideBot && /^dependabot(?:\[bot\])?$/i.test(row.author))
    && (!term || [row.title, '#' + row.number, row.author].some(value => value.toLowerCase().includes(term))))
  const current = matches.filter(row => row.open)
  const visible = all ? matches : current
  const partial = page?.receipt?.completeness === 'partial'
  const refreshing = busy || loading || page?.receipt?.freshness === 'refreshing'
  const reset = () => { setSearch(''); setStatus(''); setRepo(''); setHideBot(false) }
  return <section aria-label="Pull requests" className="pull-page">
    <div className="pull-list">
      <div className="pull-controls">
        <div className="pull-scope" role="group" aria-label="Показывать PR">
          {[false, true].map(mode => <button key={String(mode)}
            title={mode ? 'Открытые PR и завершённые PR из существующих рабочих областей' : undefined}
            aria-pressed={mode === all} onClick={() => {
              showAll(mode)
              if (!mode && ['closed', 'merged', 'unknown'].includes(status)) setStatus('')
            }}>
            {mode ? 'Все' : 'Открытые'}
            {page && <span>{mode ? matches.length : current.length}
              {(page.cursor || (mode && page.hasHistory && !history.data)) && '+'}</span>}
          </button>)}
        </div>
        <div className="pull-search">
          <Search />
          <input type="search" aria-label="Поиск pull requests" placeholder="Название, номер или автор"
            value={search} onChange={event => setSearch(event.target.value)} />
        </div>
        <label>
          <select value={repo} aria-label="Репозиторий" onChange={event => setRepo(event.target.value)}>
            <option value="">Все репозитории</option>
            {repo && !repositories.includes(repo) && <option>{repo}</option>}
            {repositories.map(name => <option key={name}>{name}</option>)}
          </select>
          <ChevronDown />
        </label>
        <label>
          <select value={status} aria-label="Состояние" onChange={event => setStatus(event.target.value)}>
            <option value="">Все состояния</option>
            {Object.entries(statuses).map(([id, name]) =>
              <option key={id} value={id} disabled={!all && ['closed', 'merged', 'unknown'].includes(id)}>{name}</option>)}
          </select>
          <ChevronDown />
        </label>
      </div>
      <div className="pull-options">
        <label>
          <input type="checkbox" checked={hideBot} onChange={event => setHideBot(event.target.checked)} />
          Скрыть Dependabot
        </label>
        {filtered && <button className="text-link hover:underline" onClick={reset}>Сбросить фильтры</button>}
        <div className="pull-fresh">
          <span role="status">{refreshing ? 'Обновление…' : received && 'Получено в ' + received}</span>
          <IconButton title="Обновить pull requests" size="xs" disabled={busy || loading}
            onClick={() => run(async () => { await api('pulls/refresh', 'POST', {}); refresh() })}>
            <RefreshCw className={refreshing ? 'motion-safe:animate-spin' : ''} />
          </IconButton>
        </div>
      </div>
      <div className="pull-notices">
        {partial && <span className="text-caution">Данные получены не из всех репозиториев</span>}
        {page?.linkedUnavailable && <span className="text-caution">Связи с рабочими областями недоступны</span>}
        {history.data?.linkedUnavailable && <span className="text-caution">История PR получена не полностью</span>}
        {all && page?.hasHistory && !history.data && !history.error && <span>Загружаем историю PR…</span>}
        {page?.cursor && filtered && <span>Фильтры применены к загруженным PR</span>}
      </div>
      {error && <Retry error={error} refresh={refresh} />}
      {history.error && <Retry error={history.error} refresh={refreshHistory} />}
      {!page && !error && <Loading />}
      {page && <div className="pull-table">
        <div className="pull-head">
          <span>Pull request</span><span>Состояние</span><span>Рабочая область</span>
        </div>
        {visible.map(row => <article key={row.href ?? row.repository + '#' + row.number} className="pull-row">
          <div className="pull-name">
            <PullTitle row={row} />
            <p className="pull-meta">
              <code>{row.repository}</code>{row.author && ' · ' + row.author}
              {!!row.comments && <span className="ml-2 inline-flex items-center gap-1 border-l pl-2 align-middle">
                <MessageSquare className="size-3" />{row.comments}
              </span>}
            </p>
          </div>
          <PullState row={row} />
          <div className="pull-areas">
            {row.workspaces.map(area => <button key={area.id} title={area.title} onClick={() => open(area.id)}>
              <span className="truncate">{area.title}</span><ArrowUpRight className="size-3.5" />
            </button>)}
            {!row.workspaces.length && <span>{page.linkedUnavailable ? 'Нет данных' : 'Не привязан'}</span>}
          </div>
        </article>)}
        {!visible.length && <div className="grid justify-items-center gap-2 p-8 text-center text-muted" role="status">
          <GitPullRequest className="size-5" />
          {filtered ? 'Подходящих pull requests нет' : all ? 'Нет pull requests' : 'Нет открытых PR'}
          {!all && !!page.hasHistory && <button className="text-link hover:underline" onClick={() => showAll(true)}>
            Показать завершённые PR из рабочих областей
          </button>}
        </div>}
      </div>}
      {page?.cursor && <Button variant="outline" className="mt-4" disabled={loading} onClick={more}>Показать ещё</Button>}
    </div>
  </section>
}
