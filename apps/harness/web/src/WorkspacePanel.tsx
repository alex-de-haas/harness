import { useState, type ReactNode } from 'react'
import { Dialog } from 'radix-ui'
import {
  ChevronDown, ChevronRight, ExternalLink, FileDiff, FolderGit2, GitBranch, History,
  Play, Plus, Square, Trash2, X,
} from 'lucide-react'
import { api, requestId } from './api'
import { ResizablePane } from './Sidebar'
import { useAction, useData } from './data'
import { Input, RadioGroup, RadioGroupItem } from './controls'
import { Button, IconButton, Loading, Modal, Retry, cn } from './ui'
import { AreaMenu, type AreaControls } from './WorkspaceActions'
import { PullIcon, PullState, PullTitle } from './PullRequests'
import { inspectedPull, type InspectedPull } from './pulls'
import {
  changes, previewLink, repositoryName, workspacePath,
  type Environment, type Inspection, type Tree, type Workspace,
} from './workspaces'
import { WorkspaceSwitch } from './WorkspaceSwitch'
import { WorkspacePlan } from './WorkspaceProgress'

function Pull({ pull }: { pull: InspectedPull }) {
  const row = inspectedPull(pull)
  return <div className="workspace-pr">
    <PullTitle row={row} /><PullState row={row} compact />
    {pull.unavailable && <p className="ml-6 text-xs text-caution">{pull.unavailable}</p>}
  </div>
}

function Repository({ tree }: { tree: Tree }) {
  const [expanded, expand] = useState(true)
  const [showHistory, reveal] = useState(false)
  const [filesOpen, showFiles] = useState(false)
  const { count, stats, truncated } = changes(tree)
  const error = tree.detailError || tree.observation?.error || tree.observation?.local?.error
  const pulls = tree.pullRequests ?? []
  const current = pulls.filter(pull => !pull.historical || pull.observation?.state === 'open')
  const sorted = [...current, ...pulls.filter(pull => pull.historical && pull.observation?.state !== 'open')]
  const limit = Math.max(3, current.length)
  const files = tree.sessionChanges ?? []
  const summary = <>
    <FileDiff />Файлов с правками {count}{truncated && '+'}
    {stats && <span className="ml-auto flex gap-2 font-mono text-xs font-medium">
      <span className="text-active">+{stats.additions}</span><span className="text-danger">−{stats.deletions}</span>
    </span>}
  </>
  return <section className="workspace-tree">
    <button className="workspace-tree-title" aria-expanded={expanded} onClick={() => expand(!expanded)}>
      {expanded ? <ChevronDown className="size-3.5 text-muted" /> : <ChevronRight className="size-3.5 text-muted" />}
      <FolderGit2 className="text-muted" />
      <b className="min-w-0 flex-1 truncate" title={tree.repository}>{repositoryName(tree.repository)}</b>
      {!expanded && sorted.slice(0, 4).map(pull => <PullIcon key={pull.url} row={inspectedPull(pull)} />)}
      {!!pulls.length && <span className="shrink-0 text-xs text-muted">{pulls.length} PR</span>}
    </button>
    {expanded && <>
      <p className="mt-1 mb-2 flex items-center gap-1.5 font-mono text-[11.5px] wrap-anywhere text-muted">
        <GitBranch className="size-3.5" />{tree.branch}
      </p>
      {tree.observation?.conflict && <p className="text-sm text-danger">Конфликт изменений</p>}
      {error && <p className="text-xs wrap-anywhere text-danger">{error}</p>}
      {count ? files.length ? <button className="workspace-changes" onClick={() => showFiles(true)}>
        {summary}<ChevronRight />
      </button> : <div className="workspace-changes">{summary}</div> : !error && <p className="text-xs text-muted">
        {count === 0 ? 'Без локальных изменений' : 'Нет данных об изменениях'}
      </p>}
      {filesOpen && <Modal title="Изменения в файлах" close={() => showFiles(false)}>
        <div className="mb-3 text-muted">{repositoryName(tree.repository)} · <code>{tree.branch}</code></div>
        <ul className="max-h-[45dvh] divide-y overflow-y-auto">
          {files.map(file => <li key={file.path} className="flex items-baseline gap-2 py-2 text-xs">
            <code className="min-w-0 flex-1 wrap-anywhere">{file.path}</code>
            <span className="text-muted">{file.status}</span>
            {file.lineStats && <><span className="text-active">+{file.lineStats.additions}</span>
              <span className="text-danger">−{file.lineStats.deletions}</span></>}
          </li>)}
        </ul>
        {(truncated || (count ?? 0) > files.length) && <p className="mt-3 text-muted">Показана часть файлов</p>}
      </Modal>}
      {!!sorted.length && <div className="mt-1.5 divide-y">
        {(showHistory ? sorted : sorted.slice(0, limit)).map(pull => <Pull key={pull.url} pull={pull} />)}
        {sorted.length > limit && <Button variant="ghost" size="sm" className="h-auto w-full justify-start gap-2 px-0 pt-1.5 pb-0 text-xs"
          aria-expanded={showHistory} onClick={() => reveal(!showHistory)}>
          <History />{showHistory ? 'Свернуть историю' : 'История · ещё ' + (sorted.length - limit) + ' PR'}
          <ChevronDown className={showHistory ? 'rotate-180' : ''} />
        </Button>}
      </div>}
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
      <Input type="search" aria-label="Поиск приложения" placeholder="Название или идентификатор приложения"
        value={search} onChange={event => setSearch(event.target.value)} />
      <RadioGroup aria-label="Приложение" className="max-h-[42dvh] gap-0 overflow-y-auto"
        value={choice?.id ?? ''} disabled={busy} onValueChange={id => select({ id, requestId: requestId() })}>
        {options.map(app => <label key={app.id} className="flex cursor-pointer items-center gap-2 rounded-lg p-2 hover:bg-soft">
          <RadioGroupItem value={app.id} />
          <span className="min-w-0 wrap-anywhere">{app.name}<small className="block text-muted">{app.id}</small></span>
        </label>)}
      </RadioGroup>
      {!options.length && <p className="text-muted">Нет подходящих приложений</p>}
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
  return <div className="workspace-env">
    <div className="flex items-center gap-1">
      <button className="workspace-env-name" onClick={() => show(!details)}
        aria-expanded={details}>
        <span className={cn('size-[7px] shrink-0 rounded-full bg-muted', running && 'bg-active', env.error && 'bg-danger')} />
        <span className="truncate" title={env.label}>{env.label}</span>
        <ChevronRight className={cn('size-3 text-muted', details && 'rotate-90')} />
      </button>
      <IconButton title={running ? 'Остановить окружение' : 'Запустить окружение'} size="xs"
        disabled={busy || ['starting', 'stopping'].includes(env.state)} onClick={() => action(running ? 'stop' : 'start')}>
        {running ? <Square /> : <Play />}
      </IconButton>
      {!running && <IconButton title="Удалить окружение" className="workspace-remove" size="xs" disabled={busy}
        onClick={() => confirm(true)}><Trash2 /></IconButton>}
    </div>
    <p className="mt-0.5 ml-3.5 text-xs wrap-anywhere text-muted">
      {labels[env.state] ?? env.state}{!details && apps.length > 0 && ' · ' + apps.map(app => app.displayName).join(', ')}
    </p>
    {details && <div className="mt-3 space-y-2 rounded-lg border bg-paper p-3 text-xs">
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
      {running && <div className="flex items-center justify-between gap-2 border-t pt-2">
        {link && <a className="inline-flex items-center gap-1 text-link hover:underline" href={new URL('/login', link).href}
          target="_blank" rel="noopener noreferrer">Открыть окружение<ExternalLink /></a>}
        <IconButton title="Удалить окружение" className="workspace-remove ml-auto" size="xs" disabled={busy}
          onClick={() => confirm(true)}><Trash2 /></IconButton>
      </div>}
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
      <label>Название<Input required maxLength={120} value={draft.label} disabled={busy}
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

function Inspector({ area, controls, close, overlay, changed, openChat }: PanelProps) {
  const path = workspacePath(area.id)
  const { data, error, refresh } = useData<Inspection>(area.deleteRequestId ? null : path, 12_000)
  const [dialog, manage] = useState<'repo' | 'env'>()
  const { busy, run } = useAction()
  const pending = data?.workspace.pendingAppId || area.pendingAppId
  const trees = data?.detail?.worktrees ?? []
  const props = { path, refresh: () => { changed(); refresh() }, close: () => manage(undefined) }
  return <div className="workspace-detail">
    <header className="workspace-head">
      <h2 className="line-clamp-2 min-w-0 flex-1 text-base leading-[22px] font-semibold" title={area.title}>{area.title}</h2>
      <AreaMenu area={area} controls={controls} panel />
      {overlay && <IconButton title="Закрыть панель" onClick={close}><X /></IconButton>}
    </header>
    <div className="workspace-body">
      {!area.deleteRequestId && (area.coreId || data?.workspace.coreId) &&
        <WorkspacePlan areaId={area.id} openChat={openChat} />}
      {area.deleteRequestId ? <Button variant="outline" onClick={() => controls.manage({ type: 'delete', area })}>
        Продолжить удаление
      </Button> : error ? <Retry error={error} refresh={refresh} /> : !data && <Loading />}
      {data && <>
        <WorkspaceSwitch data={data} refresh={props.refresh} />
        <section>
          <div className="workspace-label">
            <h3>Тестовые окружения</h3>
            <IconButton title="Установить окружение" size="xs" disabled={!trees.length || !!pending || data.previewsUnavailable}
              onClick={() => manage('env')}><Plus /></IconButton>
          </div>
          {data.previewsUnavailable && <p className="text-sm text-caution">Сведения об окружениях недоступны</p>}
          {(data.environments ?? []).filter(env => env.state !== 'finished').map(env => <EnvironmentRow key={env.id}
            env={env} applications={data.applications?.[env.id]} path={path} refresh={refresh} />)}
        </section>
        <section>
          <div className="workspace-label">
            <h3>Репозитории и PR</h3>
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
          {trees.map(tree => <Repository key={tree.id} tree={tree} />)}
          {!trees.length && !pending && <p className="text-xs text-muted">Нет репозиториев</p>}
        </section>
        {dialog === 'env' && <CreateEnvironment {...props} />}
        {dialog === 'repo' && <AddRepository {...props} trees={trees} />}
      </>}
    </div>
  </div>
}

type PanelProps = {
  area: Workspace; controls: AreaControls; openChat: (id: string) => void; overlay: boolean; close: () => void; changed: () => void
}

export function ResizableInspector({ label, overlay, close, children }: {
  label: string; overlay: boolean; close: () => void; children: ReactNode
}) {
  if (overlay) return <Dialog.Root open onOpenChange={open => { if (!open) close() }}>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-10 bg-slate-950/45 backdrop-blur-xs" />
      <Dialog.Content className="fixed inset-y-0 right-0 z-20 w-[358px] max-w-full border-l" aria-describedby={undefined}>
        <Dialog.Title className="sr-only">{label}</Dialog.Title>
        {children}
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>
  return <ResizablePane side="right" label={label}>{children}</ResizablePane>
}

export function WorkspacePanel(props: PanelProps) {
  return <ResizableInspector label="Рабочая область" overlay={props.overlay} close={props.close}>
    <Inspector {...props} />
  </ResizableInspector>
}
