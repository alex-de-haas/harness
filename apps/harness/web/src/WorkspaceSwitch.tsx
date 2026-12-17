import { useContext, useState } from 'react'
import { AppWindow, ArrowRightLeft, Cpu, RotateCcw } from 'lucide-react'
import { api, HttpError, requestId } from './api'
import { useAction } from './data'
import { Checkbox } from './controls'
import { Button, Directory, Logo, Modal, ProviderIcon, cn, iconSource } from './ui'
import { workspacePath, type Activation, type Inspection } from './workspaces'

type Selection = { coreSelected: boolean; apps?: { appId: string; selected: boolean }[] }
type Participant = { id: string; name: string; kind: string; selected: boolean; worktreeId?: string; unavailable?: string }
type Review = {
  plan: { participants: Participant[] }
  planDigest: string
  consequences: string[]
}

function targets(activation: Activation) {
  const apps = activation.apps.filter(id => !activation.returnedApps?.includes(id))
  const core = !!activation.coreWorktreeId && !activation.coreReturned && !activation.coreSupersededBy
  return { apps, core }
}

type SwitchRequest =
  | { kind: 'apply'; review: Review; selection: Selection; requestId: string; coreDenied?: boolean }
  | { kind: 'return'; commands: { activationId: string; return: ReturnType<typeof targets> & { requestId: string } }[] }

export function WorkspaceSwitch({ data, refresh }: { data: Inspection; refresh: () => void }) {
  const directory = useContext(Directory)
  const { busy, run } = useAction()
  const [operation, setOperation] = useState<SwitchRequest>()
  const [accept, check] = useState(false)
  const path = workspacePath(data.workspace.id) + '/activation/'
  const trees = data.detail?.worktrees ?? []
  const apps = new Map(trees.flatMap(tree => tree.apps.map(app => [app.appId, app] as const)))
  const live = (data.activations ?? []).filter(a => !['returned', 'cancelled'].includes(a.phase))
  const hasCore = trees.some(tree => tree.core) || live.some(a => a.coreWorktreeId)
  if (hasCore) apps.set('hosty:core', { appId: 'hosty:core', name: 'Ядро', installed: true })
  const waiting = live.find(a => a.phase !== 'active')
  const active = new Set(live.filter(a => a.phase === 'active').flatMap(a => {
    const { apps, core } = targets(a)
    return core ? [...apps, 'hosty:core'] : apps
  }))

  const prepare = () => run(async () => {
    check(false)
    if (waiting && waiting.phase !== 'preparing') {
      try { await api(path + 'resume', 'POST', { activationId: waiting.id }) }
      finally { refresh() }
      return
    }
    if (active.size && !waiting) {
      const commands = live.map(a => ({ activationId: a.id, return: { ...targets(a), requestId: requestId() } }))
        .filter(command => command.return.apps.length || command.return.core)
      setOperation({ kind: 'return', commands })
      return
    }
    // A monorepo may contain Core even when it was attached through an
    // application. Discover it without requesting Core switch permissions.
    let selection: Selection = { coreSelected: false }
    const plan = () => api<Review>(path + 'plan', 'POST', { selection })
    let review = await plan()
    let coreDenied = false
    const core = review.plan.participants.find(p => p.kind === 'core')
    // Core requires explicit deselection of unavailable apps and an exact
    // digest for the selection the user reviewed.
    const unavailable = review.plan.participants.filter(p => p.kind === 'app' && !p.selected)
    if (unavailable.length) {
      selection = { ...selection, apps: unavailable.map(p => ({ appId: p.id, selected: false })) }
      review = await plan()
    }
    if (core && !core.unavailable) {
      selection = { ...selection, coreSelected: true }
      try { review = await plan() }
      catch (error) {
        if (!(error instanceof HttpError) || error.status !== 403) throw error
        selection = { ...selection, coreSelected: false }
        coreDenied = true
      }
    }
    setOperation({ kind: 'apply', selection, requestId: waiting?.id ?? requestId(), review, coreDenied })
  })
  const submit = () => run(async () => {
    if (!operation) return
    try {
      if (operation.kind === 'apply') {
        await api(path + 'apply', 'POST', {
          requestId: operation.requestId, selection: operation.selection, planDigest: operation.review.planDigest,
        })
      } else {
        if (!accept) return
        for (const command of operation.commands) {
          await api(path + 'return', 'POST', {
            activationId: command.activationId, return: { ...command.return, acceptDataChanges: true },
          })
        }
      }
      setOperation(undefined)
    } finally { refresh() }
  })

  return <section>
    <h3 className="workspace-label">
      Приложения<span>{apps.size}</span>
    </h3>
    {[...apps.values()].map(app => {
      const current = active.has(app.appId)
      const Icon = app.appId === 'hosty:core' ? Cpu : AppWindow
      return <div key={app.appId} className="workspace-app">
        {app.appId === 'haas.harness' ? <Logo className="size-[23px] rounded-md" />
          : iconSource(directory, app.appId) || app.appId.includes('provider')
          ? <ProviderIcon appId={app.appId} className="size-[23px] rounded-md" />
          : <span className="grid size-[23px] shrink-0 place-items-center rounded-md bg-paper text-nav ring-1 ring-line"><Icon /></span>}
        <div className="min-w-0">
          <div className="truncate font-medium" title={app.appId}>{app.name}</div>
          <div className={cn('text-xs text-muted', current && 'text-active')}>
            {!app.installed ? 'Не установлено' : data.activationsUnavailable ? 'Нет данных'
              : current ? 'Эта область' : 'Вне этой области'}
          </div>
        </div>
      </div>
    })}
    {!apps.size && <p className="text-xs text-muted">Добавьте репозиторий, чтобы подключить приложение.</p>}
    {waiting && <p role="status" className={waiting.error ? 'text-danger' : 'text-muted'}>
      {waiting.error || 'Переключение приложений…'}
    </p>}
    {(apps.size > 0 || live.length > 0) && <Button variant="outline" size="sm" className="workspace-switch" onClick={prepare}
      disabled={busy || !!data.workspace.deleteRequestId || !!data.workspace.pendingAppId || data.activationsUnavailable}>
      {active.size && !waiting ? <RotateCcw /> : <ArrowRightLeft />}
      {waiting ? 'Продолжить переключение' : active.size ? 'Вернуть все обратно' : 'Переключить все на эту область'}
    </Button>}
    {data.activationsUnavailable && <p className="text-caution">Состояние переключения недоступно</p>}
    {operation && <Modal title={operation.kind === 'apply' ? 'Переключить приложения?' : 'Вернуть приложения?'}
      close={() => { if (!busy) setOperation(undefined) }}>
      <div className="space-y-4 wrap-anywhere">
        {operation.kind === 'apply' ? <>
          <p>Рабочая область «{data.workspace.title}»</p>
          <ul className="divide-y">
            {operation.review.plan.participants.filter(p => hasCore || p.kind !== 'core' || p.worktreeId || p.selected).map(p =>
              <li key={p.id} className="py-2"><b>{p.name}</b>
                {p.selected ? ' · Будет переключено' : ' · Пропустить'}
                {p.unavailable && <p className="text-caution">{p.unavailable}</p>}
              </li>)}
          </ul>
          {operation.coreDenied && <p className="text-caution">Недостаточно прав для переключения ядра. Оно останется на текущей версии.</p>}
          {operation.review.consequences.map(message => <p key={message} className="text-muted">{message}</p>)}
        </> : <>
          <p>Вернутся к предыдущим версиям</p>
          <ul>{operation.commands.flatMap(command => command.return.core
            ? [...command.return.apps, 'hosty:core'] : command.return.apps)
            .map(id => <li key={id}>{apps.get(id)?.name ?? id}</li>)}</ul>
          <label className="flex items-start gap-2">
            <Checkbox checked={accept} onCheckedChange={checked => check(checked === true)} />
            Подтверждаю совместимость текущих данных с предыдущими версиями. Данные не откатятся.
          </label>
        </>}
        <div className="flex justify-end gap-2">
          <Button variant="outline" disabled={busy} onClick={() => setOperation(undefined)}>Отмена</Button>
          <Button disabled={busy || (operation.kind === 'apply'
            ? !operation.review.plan.participants.some(p => p.selected) : !accept)}
            onClick={submit}>{operation.kind === 'apply' ? 'Переключить' : 'Вернуть'}</Button>
        </div>
      </div>
    </Modal>}
  </section>
}
