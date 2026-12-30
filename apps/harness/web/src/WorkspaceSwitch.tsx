import { useContext, useState } from 'react'
import { AppWindow, ArrowRightLeft, Cpu, LoaderCircle, RotateCcw } from 'lucide-react'
import { api, HttpError, requestId } from './api'
import { useAction } from './data'
import { coreComponentId } from './WorkspaceSources'
import { Checkbox, Select } from './controls'
import { Button, Directory, Logo, Modal, ProviderIcon, cn, iconSource } from './ui'
import { workspacePath, type Activation, type Inspection } from './workspaces'

type Selection = { coreSelected: boolean; apps?: { appId: string; selected: boolean; runtime?: string }[] }
type Participant = {
  id: string; name: string; kind: string; selected: boolean; worktreeId?: string; unavailable?: string
  targetRuntime?: string; availableRuntimes?: string[]
}
type Review = {
  plan: { participants: Participant[]; coreInstance?: string; coreSourceRevision?: string }
  planDigest: string
  consequences: string[]
}

function targets(activation: Activation) {
  const apps = activation.apps.filter(id => !activation.returnedApps?.includes(id))
  const core = !!activation.coreWorktreeId && !activation.coreReturned && !activation.coreSupersededBy
  return { apps, core }
}

// Only a released, pre-stop preparation can be replaced. Core rejects its old
// request ID after a restart or change of Core source, even with a new digest.
function obsoletePreparation(previous: Activation | undefined, { plan }: Review) {
  return previous?.phase === 'preparing' && previous.preparationReleased && (
    (previous.coreInstance && plan.coreInstance && previous.coreInstance !== plan.coreInstance)
    || (previous.coreSourceRevision && plan.coreSourceRevision && previous.coreSourceRevision !== plan.coreSourceRevision)
  )
}

type SwitchRequest =
  | { kind: 'apply'; review: Review; selection: Selection; requestId: string; coreDenied?: boolean }
  | { kind: 'return'; commands: { activationId: string; return: ReturnType<typeof targets> & { requestId: string } }[] }

export function WorkspaceSwitch({ data, refresh }: { data: Inspection; refresh: () => void }) {
  const directory = useContext(Directory)
  const { busy, run } = useAction()
  const [operation, setOperation] = useState<SwitchRequest>()
  const [applying, setApplying] = useState(false)
  const [reviewing, preview] = useState<Set<string>>()
  const [accept, check] = useState(false)
  const path = workspacePath(data.workspace.id) + '/activation/'
  const trees = data.detail?.worktrees ?? []
  const apps = new Map(trees.flatMap(tree => tree.apps.map(app => [app.appId, app] as const)))
  const activations = data.activations ?? []
  const released = (a: Activation) => a.phase === 'preparing' && a.preparationReleased
  const live = activations.filter(a => !['returned', 'cancelled'].includes(a.phase) && !released(a))
  const hasCore = trees.some(tree => tree.core) || live.some(a => a.coreWorktreeId)
  const boundCore = (worktreeId?: string) => trees.some(tree => tree.core && tree.id === worktreeId)
  if (hasCore) apps.set(coreComponentId, { appId: coreComponentId, name: 'Hosty Core', installed: true })
  const active = new Set(live.filter(a => a.phase === 'active').flatMap(a => {
    const { apps, core } = targets(a)
    return core ? [...apps, coreComponentId] : apps
  }))
  // Dashboard app switches have a source binding but no group activation to return.
  const selected = new Set(trees.flatMap(tree => (tree.consumers ?? [])
    .filter(c => c.kind === 'source-selection' && tree.apps.some(app => app.appId === c.reference && app.installed))
    .map(c => c.reference)))
  const pending = applying || data.activationPending
  const waiting = live.find(a => a.phase !== 'active')
    ?? (!active.size && !selected.size ? activations.find(released) : undefined)
  const retained = operation?.kind === 'apply' && operation.requestId === waiting?.id ? waiting : undefined

  const plan = (selection: Selection) => api<Review>(path + 'plan', 'POST', { selection })
  const reviewSwitch = async (before: Review, chosen: Set<string>, id: string, change?: { appId: string; runtime: string }) => {
    // Core defaults to all eligible apps and requires explicit exclusions for
    // unavailable apps. Keep the payload stable for a retained preparation.
    const choices: NonNullable<Selection['apps']> = []
    for (const p of before.plan.participants) {
      if (p.kind !== 'app') continue
      const selected = chosen.has(p.id)
      const runtime = p.id === change?.appId ? change.runtime
        : (p.availableRuntimes?.length ?? 0) > 1 ? p.targetRuntime : undefined
      if (!selected) choices.push({ appId: p.id, selected: false })
      else if (runtime) choices.push({ appId: p.id, selected: true, runtime })
    }
    choices.sort((a, b) => a.appId < b.appId ? -1 : a.appId > b.appId ? 1 : 0)
    const coreSelected = chosen.has(coreComponentId)
    const selection: Selection = { coreSelected, ...(choices.length ? { apps: choices } : {}) }
    try {
      const review = await plan(selection)
      // The digest covers the resolved checkout. Preserve the selection shape
      // for retries, but reject a new source if the host changed between plans.
      if (coreSelected) {
        const expected = waiting?.coreWorktreeId ?? before.plan.participants.find(p => p.kind === 'core')?.worktreeId
        const resolved = review.plan.participants.find(p => p.kind === 'core')
        if (!expected || !resolved?.selected || resolved.worktreeId !== expected) {
          setOperation(undefined)
          refresh()
          throw new Error('Изменилась рабочая копия ядра. Проверьте компоненты заново.')
        }
      }
      const coreDenied = operation?.kind === 'apply' && operation.coreDenied
      setOperation({ kind: 'apply', selection, requestId: id, review, coreDenied })
    } catch (error) {
      if (!coreSelected || !(error instanceof HttpError) || error.status !== 403 || waiting) throw error
      const fallback = { ...selection, coreSelected: false }
      const review = await plan(fallback)
      setOperation({ kind: 'apply', selection: fallback, requestId: id, review, coreDenied: true })
    }
  }
  const toggle = (id: string, runtime?: string) => run(async () => {
    if (operation?.kind !== 'apply' || (retained && !(runtime && retained.apps.includes(id)))) return
    const chosen = new Set(retained?.apps ?? operation.review.plan.participants.filter(p => p.selected).map(p => p.id))
    if (retained?.coreWorktreeId) chosen.add(coreComponentId)
    if (!runtime && chosen.has(id)) chosen.delete(id)
    else chosen.add(id)
    preview(chosen)
    try { await reviewSwitch(operation.review, chosen, retained?.id ?? requestId(), runtime ? { appId: id, runtime } : undefined) }
    finally { preview(undefined) }
  })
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
    // Discovery also lists Core when an app happens to share its repository.
    // Only an explicit binding can preselect it for the user.
    const initial = { coreSelected: false }
    const review = await plan(initial)
    const participants = review.plan.participants
    const chosen = new Set(waiting?.apps ?? participants.filter(p => p.kind === 'app' && p.selected).map(p => p.id))
    const core = participants.find(p => p.kind === 'core')
    if (waiting ? waiting.coreWorktreeId : core && !core.unavailable && boundCore(core.worktreeId)) chosen.add(coreComponentId)
    const id = waiting && !obsoletePreparation(waiting, review) ? waiting.id : requestId()
    if (!chosen.has(coreComponentId) && participants.every(p => p.kind !== 'app' || chosen.has(p.id))) {
      setOperation({ kind: 'apply', selection: initial, requestId: id, review })
    } else await reviewSwitch(review, chosen, id)
  })
  const submit = () => run(async () => {
    if (!operation) return
    try {
      if (operation.kind === 'apply') {
        setApplying(true)
        await api(path + 'apply', 'POST', {
          requestId: operation.requestId, selection: operation.selection, planDigest: operation.review.planDigest,
        }, AbortSignal.timeout(61 * 60_000))
      } else {
        if (!accept) return
        for (const command of operation.commands) {
          await api(path + 'return', 'POST', {
            activationId: command.activationId, return: { ...command.return, acceptDataChanges: true },
          })
        }
      }
      setOperation(undefined)
    } catch (error) {
      if (operation.kind === 'apply') setOperation(undefined)
      throw error
    } finally {
      setApplying(false)
      refresh()
    }
  })

  return <section>
    <h3 className="workspace-label">
      Компоненты<span>{apps.size}</span>
    </h3>
    {[...apps.values()].map(app => {
      const current = active.has(app.appId) || selected.has(app.appId)
      const Icon = app.appId === coreComponentId ? Cpu : AppWindow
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
    {!apps.size && <p className="text-xs text-muted">Добавьте репозиторий, чтобы подключить ядро или приложение.</p>}
    {pending ? <p role="status" className="flex items-center gap-2 text-muted">
      <LoaderCircle className="shrink-0 motion-safe:animate-spin" /> Подготовка компонентов… Можно закрыть панель.
    </p> : waiting && <p role="status" className={waiting.error ? 'text-danger' : 'text-muted'}>
      {released(waiting) ? 'Подготовка прервалась до переключения. Проверьте компоненты и повторите попытку.'
        : waiting.error || 'Переключение компонентов…'}
    </p>}
    {(apps.size > selected.size || live.length > 0 || pending) && <Button variant="outline" size="sm" className="workspace-switch" onClick={prepare}
      disabled={busy || pending || !!data.workspace.deleteRequestId || !!data.workspace.pendingAppId || data.activationsUnavailable}>
      {active.size && !waiting ? <RotateCcw /> : <ArrowRightLeft />}
      {pending ? 'Идёт подготовка' : waiting ? 'Продолжить переключение' : active.size ? 'Вернуть все обратно' : 'Переключить компоненты'}
    </Button>}
    {data.activationsUnavailable && <p className="text-caution">Состояние переключения недоступно</p>}
    {operation && <Modal title={operation.kind === 'apply' ? 'Переключить компоненты?' : 'Вернуть компоненты?'}
      close={() => { if (!busy || applying) setOperation(undefined) }}>
      <div className="space-y-4 wrap-anywhere">
        {operation.kind === 'apply' ? <>
          <p>Рабочая область «{data.workspace.title}»</p>
          {applying ? <p role="status" className="text-muted">Сборка может занять несколько минут. Окно можно закрыть.</p>
            : obsoletePreparation(waiting, operation.review) && <p className="text-caution">Core изменился. После подтверждения начнётся новая попытка.</p>}
          <ul className="divide-y" aria-busy={busy}>
            {operation.review.plan.participants.filter(p => hasCore || p.kind !== 'core' || p.worktreeId || p.selected).map(p => {
              const core = p.kind === 'core'
              const name = core ? 'Hosty Core' : p.name
              const disabled = !!p.unavailable || (core && !!operation.coreDenied)
              return <li key={p.id} className="py-2">
                <label className={cn('flex items-center gap-2 font-medium', disabled ? 'text-muted' : 'cursor-pointer')}>
                  <Checkbox aria-label={name} checked={reviewing?.has(p.id) ?? p.selected} disabled={disabled || busy || !!retained}
                    onCheckedChange={() => toggle(p.id)} />
                  {name}
                </label>
                {!core && p.availableRuntimes && p.availableRuntimes.length > 1 &&
                  <Select aria-label={`Профиль запуска ${name}`} className="mt-2"
                    placeholder="Выберите профиль запуска" value={p.targetRuntime ?? ''}
                    options={p.availableRuntimes.map(value => ({ value, label: value }))}
                    disabled={busy || (!!retained && !retained.apps.includes(p.id))}
                    onValueChange={runtime => toggle(p.id, runtime)} />}
                {p.unavailable && (p.targetRuntime || (p.availableRuntimes?.length ?? 0) <= 1) &&
                  <p className="mt-1 text-xs text-caution">{p.unavailable}</p>}
                {core && p.worktreeId && !boundCore(p.worktreeId) &&
                  <p className="mt-1 text-xs text-muted">Ядро найдено в репозитории приложения.</p>}
              </li>
            })}
          </ul>
          {reviewing ? <p role="status" className="flex items-center gap-2 text-sm text-muted">
            <LoaderCircle className="motion-safe:animate-spin" /> Проверяем выбранные компоненты…
          </p> : <>
            {operation.selection.coreSelected && <p className="text-sm text-caution">Для переключения ядра потребуется перезапуск Core.</p>}
            {operation.coreDenied && <p className="text-caution">Недостаточно прав для переключения ядра. Оно останется на текущей версии.</p>}
            {operation.review.consequences.map(message => <p key={message} className="text-muted">{message}</p>)}
          </>}
        </> : <>
          <p>Вернутся к предыдущим версиям</p>
          <ul>{operation.commands.flatMap(command => command.return.core
            ? [...command.return.apps, coreComponentId] : command.return.apps)
            .map(id => <li key={id}>{apps.get(id)?.name ?? id}</li>)}</ul>
          <label className="flex items-start gap-2">
            <Checkbox checked={accept} onCheckedChange={checked => check(checked === true)} />
            Подтверждаю совместимость текущих данных с предыдущими версиями. Данные не откатятся.
          </label>
        </>}
        <div className="flex justify-end gap-2">
          <Button variant="outline" disabled={busy && !applying} onClick={() => setOperation(undefined)}>{applying ? 'Свернуть' : 'Отмена'}</Button>
          <Button disabled={busy || pending || (operation.kind === 'apply'
            ? !operation.review.plan.participants.some(p => p.selected)
              || retained?.apps.some(id => !operation.review.plan.participants.some(p => p.id === id && p.selected))
            : !accept)}
            onClick={submit}>{operation.kind === 'apply' ? 'Переключить' : 'Вернуть'}</Button>
        </div>
      </div>
    </Modal>}
  </section>
}
