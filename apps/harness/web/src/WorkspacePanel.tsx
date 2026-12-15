import { useState } from 'react'
import { Dialog } from 'radix-ui'
import {
  ChevronDown, ChevronRight, ExternalLink, FileDiff, FolderGit2, GitBranch, History,
  Play, Plus, Square, Trash2, X,
} from 'lucide-react'
import { api, read, requestId, save } from './api'
import { useAction, useData } from './data'
import { Button, IconButton, Loading, Modal, Retry, cn } from './ui'
import { AreaMenu, type AreaControls } from './WorkspaceActions'
import { PullState, PullTitle } from './PullRequests'
import { inspectedPull, type InspectedPull } from './pulls'
import {
  changes, previewLink, repositoryName, workspacePath,
  type Environment, type Inspection, type Tree, type Workspace,
} from './workspaces'
import { WorkspaceSwitch } from './WorkspaceSwitch'

function Pull({ pull }: { pull: InspectedPull }) {
  const row = inspectedPull(pull)
  return <div className="space-y-0.5 py-2 text-[13px]">
    <PullTitle row={row} /><PullState row={row} compact />
    {pull.unavailable && <p className="ml-6 text-xs text-caution">{pull.unavailable}</p>}
  </div>
}

function Repository({ tree }: { tree: Tree }) {
  const [expanded, expand] = useState(true)
  const [showHistory, reveal] = useState(false)
  const { count, stats, truncated } = changes(tree)
  const error = tree.detailError || tree.observation?.error || tree.observation?.local?.error
  const pulls = tree.pullRequests ?? []
  const recent = pulls.filter(pull => !pull.historical)
  const history = pulls.filter(pull => pull.historical)
  return <section className="space-y-2 py-3">
    <button className="flex w-full items-center gap-1.5" aria-expanded={expanded} onClick={() => expand(!expanded)}>
      {expanded ? <ChevronDown className="size-3.5 text-muted" /> : <ChevronRight className="size-3.5 text-muted" />}
      <FolderGit2 className="text-muted" />
      <b className="truncate">{repositoryName(tree.repository)}</b>
      {!!pulls.length && <span className="ml-auto shrink-0 text-xs text-muted">{pulls.length} PR</span>}
    </button>
    {expanded && <>
      <p className="flex items-center gap-1.5 font-mono text-xs wrap-anywhere text-muted"><GitBranch />{tree.branch}</p>
      {tree.observation?.conflict && <p className="text-sm text-danger">Конфликт изменений</p>}
      {error && <p className="text-xs wrap-anywhere text-danger">{error}</p>}
      {count ? <div className="flex flex-wrap items-center gap-1.5 rounded-lg border bg-paper px-2 py-1.5 text-xs">
        <FileDiff className="text-muted" />Файлов с правками {count}{truncated && '+'}
        {stats && <><span className="ml-auto text-active">+{stats.additions}</span>
          <span className="text-danger">−{stats.deletions}</span></>}
      </div> : !error && <p className="text-xs text-muted">
        {count === 0 ? 'Без локальных изменений' : 'Нет данных об изменениях'}
      </p>}
      <div className="divide-y">
        {recent.map(pull => <Pull key={pull.url} pull={pull} />)}
        {history.length > 0 && <Button variant="ghost" size="sm" className="px-0 text-xs"
          aria-expanded={showHistory} onClick={() => reveal(!showHistory)}>
          <History />История · ещё {history.length} PR<ChevronDown className={showHistory ? 'rotate-180' : ''} />
        </Button>}
        {showHistory && history.map(pull => <Pull key={pull.url} pull={pull} />)}
      </div>
    </>}
  </section>
}

type MutationProps = { path: string; refresh: () => void }

function AddRepository({ path, refresh, close, trees }: MutationProps & { close: () => void; trees: Tree[] }) {
  const { data, error, refresh: retry } = useData<{ apps: { id: string; name: string }[] }>('workspace-apps')
  const [search, setSearch] = useState('')
  const [choice, select] = useState<{ id: string; requestId: string }>()
  const { busy, run } = useAction()
  const linked = new Set(trees.flatMap(tree => tree.apps.map(app => app.appId)))
  const options = data?.apps.filter(app => !linked.has(app.id)
    && (app.id + ' ' + app.name).toLowerCase().includes(search.trim().toLowerCase()))
  return <Modal title="Добавить репозиторий" close={() => { if (!busy) close() }}>
    {error ? <Retry error={error} refresh={retry} /> : !options ? <Loading /> : <div className="space-y-4">
      <input type="search" aria-label="Поиск приложения" placeholder="Название или идентификатор приложения"
        value={search} onChange={event => setSearch(event.target.value)} />
      <div className="max-h-[42dvh] overflow-y-auto">
        {options.map(app => <label key={app.id} className="flex cursor-pointer items-center gap-2 rounded-lg p-2 hover:bg-soft">
          <input type="radio" name="app" checked={choice?.id === app.id} disabled={busy}
            onChange={() => select({ id: app.id, requestId: requestId() })} />
          <span className="min-w-0 wrap-anywhere">{app.name}<small className="block text-muted">{app.id}</small></span>
        </label>)}
        {!options.length && <p className="text-muted">Нет подходящих приложений</p>}
      </div>
      <div className="flex justify-end gap-2">
        <Button variant="outline" onClick={close} disabled={busy}>Отмена</Button>
        <Button disabled={busy || !choice || !options.some(app => app.id === choice?.id)} onClick={() => run(async () => {
          if (!choice) return
          try { await api(path + '/repositories', 'POST', { appId: choice.id, requestId: choice.requestId }) }
          finally { refresh() }
          close()
        })}>{busy ? 'Добавляем…' : 'Добавить'}</Button>
      </div>
    </div>}
  </Modal>
}

const labels: Record<string, string> = {
  running: 'Запущено', stopped: 'Остановлено', starting: 'Запуск', stopping: 'Остановка',
  failed: 'Ошибка', 'cleanup-failed': 'Ошибка удаления', 'quota-exceeded': 'Превышен лимит',
}

function EnvironmentRow({ env, applications, path, refresh }: MutationProps & {
  env: Environment; applications?: Inspection['applications'][string]
}) {
  const { busy, run } = useAction()
  const [details, show] = useState(false)
  const [remove, confirm] = useState(false)
  const running = env.state === 'running'
  const link = previewLink(env.previewUrl)
  const apps = applications?.apps ?? []
  const action = (kind: 'start' | 'stop' | 'finish') => run(async () => {
    try {
      await api(path + '/environments/' + encodeURIComponent(env.id) + '/' + kind,
        'POST', { requestId: requestId(), expectedRevision: env.revision })
      confirm(false)
    } finally { refresh() }
  })
  return <div className="space-y-1 py-2">
    <div className="flex items-center gap-1">
      <span className={cn('mr-1 size-2 shrink-0 rounded-full bg-muted', running && 'bg-active', env.error && 'bg-danger')} />
      <button className="flex min-w-0 flex-1 items-center gap-1 text-[13px] font-medium" onClick={() => show(!details)}
        aria-expanded={details}>
        <span className="truncate" title={env.label}>{env.label}</span>
        <ChevronRight className={cn('size-3 text-muted', details && 'rotate-90')} />
      </button>
      {running && link && <a className="p-1 text-muted hover:text-ink" href={new URL('/login', link).href}
        target="_blank" rel="noopener noreferrer" title="Открыть окружение"><ExternalLink /></a>}
      <IconButton title={running ? 'Остановить окружение' : 'Запустить окружение'} size="xs"
        disabled={busy || ['starting', 'stopping'].includes(env.state)} onClick={() => action(running ? 'stop' : 'start')}>
        {running ? <Square /> : <Play />}
      </IconButton>
      <IconButton title="Удалить окружение" size="xs" disabled={busy} onClick={() => confirm(true)}><Trash2 /></IconButton>
    </div>
    <p className="ml-4 text-xs wrap-anywhere text-muted">
      {labels[env.state] ?? env.state}{!details && apps.length > 0 && ' · ' + apps.map(app => app.displayName).join(', ')}
    </p>
    {details && <div className="ml-4 space-y-1 text-xs">
      {apps.map(app => {
        const url = previewLink(app.previewUrl)
        return <p key={app.id} className="flex items-center gap-1.5 wrap-anywhere">
          {app.displayName}<span className="text-muted">{app.runtimeState}</span>
          {running && url && <a href={url} target="_blank" rel="noopener noreferrer" title={'Открыть ' + app.displayName}>
            <ExternalLink className="size-3.5" />
          </a>}
        </p>
      })}
      {!apps.length && <p className="text-muted">{applications?.error || 'Нет данных о приложениях'}</p>}
    </div>}
    {env.error && <p className="text-xs wrap-anywhere text-danger">{env.error}</p>}
    {remove && <Modal title="Удалить окружение?" close={() => { if (!busy) confirm(false) }}>
      <p>Окружение «{env.label}» и его данные будут удалены без возможности восстановления.</p>
      <div className="mt-4 flex justify-end gap-2">
        <Button variant="outline" disabled={busy} onClick={() => confirm(false)}>Отмена</Button>
        <Button variant="destructive" disabled={busy} onClick={() => action('finish')}><Trash2 />Удалить</Button>
      </div>
    </Modal>}
  </div>
}

function CreateEnvironment({ path, refresh, close }: MutationProps & { close: () => void }) {
  const [draft, edit] = useState(() => ({ label: '', requestId: requestId() }))
  const [approval, setApproval] = useState<{ approvalUrl: string; digest: string }>()
  const { busy, run } = useAction()
  return <Modal title="Установить окружение" close={() => { if (!busy) close() }}>
    <form className="fields" onSubmit={event => {
      event.preventDefault()
      if (!draft.label.trim()) return
      void run(async () => {
        const result = await api<{ approvalUrl?: string; digest?: string }>(path + '/environments', 'POST',
          { ...draft, label: draft.label.trim(), digest: approval?.digest })
        if (result.approvalUrl) {
          const approvalUrl = previewLink(result.approvalUrl)
          if (!approvalUrl || !result.digest) throw new Error('Не удалось получить ссылку на подтверждение.')
          setApproval({ approvalUrl, digest: result.digest })
          return
        }
        refresh()
        close()
      })
    }}>
      <label>Название<input required maxLength={120} value={draft.label} disabled={busy}
        onChange={event => { setApproval(undefined); edit({ label: event.target.value, requestId: requestId() }) }} /></label>
      {approval && <p role="status" className="text-sm text-muted">
        Откройте <a className="text-ink underline" href={approval.approvalUrl} target="_blank" rel="noopener noreferrer">
          запрос в Core</a>, проверьте параметры и разрешите запуск. Затем вернитесь сюда и продолжите установку.
      </p>}
      <div className="flex justify-end gap-2">
        <Button variant="outline" onClick={close} disabled={busy}>Отмена</Button>
        <Button type="submit" disabled={busy || !draft.label.trim()}>{busy ? 'Устанавливаем…' : approval ? 'Продолжить установку' : 'Установить'}</Button>
      </div>
    </form>
  </Modal>
}

function Inspector({ area, controls, close, overlay, changed }: PanelProps) {
  const path = workspacePath(area.id)
  const { data, error, refresh } = useData<Inspection>(area.deleteRequestId ? null : path, 12_000)
  const [dialog, manage] = useState<'repo' | 'env'>()
  const { busy, run } = useAction()
  const pending = data?.workspace.pendingAppId || area.pendingAppId
  const trees = data?.detail?.worktrees ?? []
  const props = { path, refresh: () => { changed(); refresh() }, close: () => manage(undefined) }
  return <div className="flex h-full flex-col bg-panel">
    <header className="flex shrink-0 items-center gap-2 border-b bg-paper px-4 py-2.5">
      <h2 className="min-w-0 flex-1 truncate font-semibold" title={area.title}>{area.title}</h2>
      <AreaMenu area={area} controls={controls} panel />
      {overlay && <IconButton title="Закрыть панель" onClick={close}><X /></IconButton>}
    </header>
    <div className="min-h-0 flex-1 overflow-y-auto p-4">
      {area.deleteRequestId ? <Button variant="outline" onClick={() => controls.manage({ type: 'delete', area })}>
        Продолжить удаление
      </Button> : error ? <Retry error={error} refresh={refresh} /> : !data && <Loading />}
      {data && <>
        <WorkspaceSwitch data={data} refresh={props.refresh} />
        <section className="border-y py-3">
          <div className="flex items-center justify-between">
            <h3 className="text-xs font-semibold tracking-widest text-muted uppercase">Тестовые окружения</h3>
            <IconButton title="Установить окружение" size="xs" disabled={!trees.length || !!pending || data.previewsUnavailable}
              onClick={() => manage('env')}><Plus /></IconButton>
          </div>
          {data.previewsUnavailable && <p className="text-sm text-caution">Сведения об окружениях недоступны</p>}
          {(data.environments ?? []).filter(env => env.state !== 'finished').map(env => <EnvironmentRow key={env.id}
            env={env} applications={data.applications?.[env.id]} path={path} refresh={refresh} />)}
        </section>
        <section className="py-3">
          <div className="flex items-center justify-between">
            <h3 className="text-xs font-semibold tracking-widest text-muted uppercase">Репозитории и PR</h3>
            <IconButton title="Добавить репозиторий" size="xs" disabled={!!pending || area.completed}
              onClick={() => manage('repo')}><Plus /></IconButton>
          </div>
          {pending && <div className="space-y-2 py-2">
            <p className="text-sm wrap-anywhere text-caution">Подключение {pending} не завершено.</p>
            <Button size="sm" variant="outline" disabled={busy} onClick={() => run(async () => {
              try { await api(path + '/repositories', 'POST', { appId: pending, requestId: requestId() }) }
              finally { props.refresh() }
            })}>Повторить подключение</Button>
          </div>}
          <div className="divide-y">{trees.map(tree => <Repository key={tree.id} tree={tree} />)}</div>
        </section>
        {dialog === 'env' && <CreateEnvironment {...props} />}
        {dialog === 'repo' && <AddRepository {...props} trees={trees} />}
      </>}
    </div>
  </div>
}

type PanelProps = {
  area: Workspace; controls: AreaControls; overlay: boolean; close: () => void; changed: () => void
}

export function WorkspacePanel(props: PanelProps) {
  const [width, setWidth] = useState(Number(read('inspector')) || 368)
  const clamp = (size: number) => Math.round(Math.max(302, Math.min(540, innerWidth * .34, size)))
  const resize = (input: number) => {
    const next = clamp(input)
    save('inspector', String(next))
    setWidth(next)
  }
  if (props.overlay) return <Dialog.Root open onOpenChange={open => { if (!open) props.close() }}>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-10 bg-slate-950/45 backdrop-blur-xs" />
      <Dialog.Content className="fixed inset-y-0 right-0 z-20 w-96 max-w-[96vw] border-l" aria-describedby={undefined}>
        <Dialog.Title className="sr-only">Рабочая область</Dialog.Title>
        <Inspector {...props} />
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>
  return <aside aria-label="Рабочая область" className="relative max-w-[34vw] shrink-0 border-l" style={{ width }}>
    <div className="resizer right-auto left-[-4px]" role="separator" aria-label="Ширина области" tabIndex={0}
      aria-orientation="vertical" aria-valuenow={clamp(width)} aria-valuemin={302} aria-valuemax={clamp(540)}
      onPointerDown={event => event.currentTarget.setPointerCapture(event.pointerId)}
      onPointerMove={event => { if (event.currentTarget.hasPointerCapture(event.pointerId)) resize(innerWidth - event.clientX) }}
      onDoubleClick={() => resize(368)}
      onKeyDown={event => {
        if (event.key === 'ArrowLeft' || event.key === 'ArrowRight')
          resize(clamp(width) + (event.key === 'ArrowLeft' ? 12 : -12))
      }} />
    <Inspector {...props} />
  </aside>
}
