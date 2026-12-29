import { useState, type Dispatch, type SetStateAction } from 'react'
import { DropdownMenu } from 'radix-ui'
import {
  CircleAlert, CircleCheck, Ellipsis, FolderInput, FolderPlus, MessageSquarePlus,
  PanelRight, Pencil, Pin, PinOff, RotateCcw, Trash2,
} from 'lucide-react'
import { api, HttpError, read, requestId, save } from './api'
import { useAction, useData } from './data'
import type { Chat, History } from './model'
import { Input, Select } from './controls'
import { attachSource, SourcePicker, useSources } from './WorkspaceSources'
import { Button, IconButton, Loading, Modal, Retry } from './ui'
import { progressCounts, type ProgressSnapshot } from './progress'
import { repositoryName, workspacePath, type Workspace } from './workspaces'

type ProgressWarning = { remainingSteps: number; blockedSteps: number; message?: string }

export type AreaAction =
  | { type: 'create'; chat?: Chat }
  | { type: 'add'; chat: Chat }
  | { type: 'complete'; area: Workspace; warning?: ProgressWarning }
  | { type: 'attach' | 'rename' | 'delete'; area: Workspace }

export type AreaControls = {
  open: (id: string) => void
  start: (id: string) => void
  manage: Dispatch<SetStateAction<AreaAction | null>>
  update: (area: Workspace, patch: { pinned?: boolean; completed?: boolean }) => void
}

export function linkItems(Item: typeof DropdownMenu.Item, chat: Chat, controls: AreaControls) {
  if (chat.workspaceId) return
  return <>
    <Item onSelect={() => controls.manage({ type: 'create', chat })}><FolderPlus />Создать рабочую область</Item>
    <Item onSelect={() => controls.manage({ type: 'add', chat })}><FolderInput />Добавить в область</Item>
  </>
}

async function toggleCompletion(area: Workspace, controls: AreaControls) {
  // The sidebar also works with the details panel closed. Check the current plan
  // on demand rather than relying on an old snapshot or a chat's activity.
  if (!area.completed && area.coreId) {
    // A slow read must not replace another dialog opened in the meantime.
    const warn = (warning?: ProgressWarning) =>
      controls.manage(current => current ?? { type: 'complete', area, warning })
    try {
      const { progress } = await api<ProgressSnapshot>(workspacePath(area.id) + '/progress',
        'GET', undefined, AbortSignal.timeout(4000))
      if (progress && !progress.completedAt) {
        const { remaining, blocked, waiting } = progressCounts(progress.steps)
        return warn({ remainingSteps: remaining, blockedSteps: blocked + waiting })
      }
    } catch {
      return warn()
    }
  }
  controls.update(area, { completed: !area.completed })
}

export function areaItems(Item: typeof DropdownMenu.Item, area: Workspace, controls: AreaControls, panel = false) {
  if (area.deleteRequestId) return <Item onSelect={() => controls.manage({ type: 'delete', area })}>
    <Trash2 />Продолжить удаление
  </Item>
  if (area.pendingWorkflow) return <Item onSelect={() => controls.update(area, { completed: area.pendingWorkflow === 'complete' })}>
    <RotateCcw />{area.pendingWorkflow === 'complete' ? 'Повторить завершение' : 'Повторить открытие'}
  </Item>
  return <>
    {!panel && <Item onSelect={() => controls.open(area.id)}><PanelRight />Открыть область</Item>}
    {!area.completed && <>
      <Item onSelect={() => controls.start(area.id)}><MessageSquarePlus />Новый чат</Item>
      <Item onSelect={() => controls.manage({ type: 'attach', area })}><FolderInput />Добавить из чатов</Item>
    </>}
    <Item onSelect={() => controls.update(area, { pinned: !area.pinned })}>
      {area.pinned ? <><PinOff />Открепить</> : <><Pin />Закрепить</>}
    </Item>
    <Item onSelect={() => controls.manage({ type: 'rename', area })}><Pencil />Переименовать</Item>
    <Item onSelect={() => void toggleCompletion(area, controls)}>
      {area.completed ? <><RotateCcw />Открыть заново</> : <><CircleCheck />Завершить</>}
    </Item>
    <Item className="text-danger" onSelect={() => controls.manage({ type: 'delete', area })}><Trash2 />Удалить</Item>
  </>
}

export function AreaMenu({ area, controls, panel = false }: { area: Workspace; controls: AreaControls; panel?: boolean }) {
  return <DropdownMenu.Root>
    <DropdownMenu.Trigger asChild>
      <IconButton title={'Действия · ' + area.title} size="xs"><Ellipsis /></IconButton>
    </DropdownMenu.Trigger>
    <DropdownMenu.Portal>
      <DropdownMenu.Content className="menu" align="end" sideOffset={4} collisionPadding={8}>
        {areaItems(DropdownMenu.Item, area, controls, panel)}
      </DropdownMenu.Content>
    </DropdownMenu.Portal>
  </DropdownMenu.Root>
}

function ProgressNotice({ warning }: { warning?: ProgressWarning }) {
  // An unreadable plan and a plan awaiting final sign-off both have zero counts in Core.
  return <div role="alert" className="flex items-start gap-2 rounded-lg bg-amber-400/10 p-3 text-sm text-caution">
    <CircleAlert className="mt-0.5 size-4 shrink-0" />
    {!warning || warning.message?.startsWith('Workspace progress is unavailable.')
      ? <p>Не удалось проверить план. В нём могут оставаться незавершённые шаги.</p>
      : <div><b>План ещё не закрыт</b>
        <p>{warning.remainingSteps ? <>Осталось шагов — {warning.remainingSteps}.
          {warning.blockedSteps > 0 && <> Из них заблокировано или ждёт ответа — {warning.blockedSteps}.</>}</>
          : 'Все шаги выполнены или пропущены.'}</p>
      </div>}
  </div>
}

type DeletePlan = {
  progressWarning?: ProgressWarning
  localOnly?: boolean
  trees?: { id: string; branch: string; repository: string; changedFiles: string[]; untrackedFiles: string[]; unmergedCommits: number }[]
  resources?: { id: string; name: string }[]
  requestId?: string
  returnTargets?: ({ key: string; name: string; replacement: string } | string)[]
  warnings?: string[]
  blockers?: string[]
}

export async function stopChat(path: string) {
  await api(path + '/stop', 'POST')
  const end = Date.now() + 15_000
  while ((await api<History>(path)).chat.status === 'running') {
    if (Date.now() > end) throw new Error('Остановка ещё не подтверждена. Чат сохранён.')
    await new Promise(resolve => setTimeout(resolve, 750))
  }
}

function DeleteArea({ area, chats, close, done }: {
  area: Workspace; chats: Chat[]; close: () => void; done: () => void
}) {
  const path = workspacePath(area.id) + '/delete'
  const { data: plan, error, refresh } = useData<DeletePlan>(path + '/details')
  const { run, busy } = useAction()
  const key = 'delete:' + area.id
  const [localId] = useState(() => read(key) ?? requestId())
  const id = plan?.requestId ?? area.deleteRequestId ?? localId
  const localOnly = plan?.localOnly === true
  const [progress, report] = useState('')
  const [failure, setFailure] = useState('')
  const running = chats.filter(chat => chat.status === 'running')
  const label = localOnly ? 'Удалить из Harness' : failure ? 'Повторить удаление'
    : area.deleteRequestId ? 'Продолжить удаление' : 'Удалить'
  const remove = () => run(async () => {
    setFailure('')
    save(key, id)
    if (running.length) {
      report('Останавливаем агентов…')
      await Promise.all(running.map(chat => stopChat('chats/' + encodeURIComponent(chat.id))))
    }
    report('Удаляем рабочую область…')
    const body = { requestId: id, confirmed: true, localOnly: plan?.localOnly,
      returnTargets: plan?.returnTargets?.map(target => typeof target === 'string' ? target : target.key) ?? [] }
    const end = Date.now() + 90_000
    for (;;) {
      const result = await api<{ ok: boolean; state?: string; error?: string | null }>(path, 'POST', body)
        .catch(error => {
          if (error instanceof HttpError && (error.status === 404 || error.status === 409)) refresh()
          throw error
        })
      if (result.ok) break
      if (result.error || result.state !== 'pending' || Date.now() > end) {
        setFailure(result.error || 'Очистка не завершена. Повторите удаление, чтобы продолжить.')
        return
      }
      await new Promise(resolve => setTimeout(resolve, 3000))
    }
    save(key, null)
    done()
  })
  return <Modal title={localOnly ? 'Удалить область из Harness?' : 'Удалить рабочую область?'} close={() => { if (!busy) close() }}>
    {error ? <Retry error={error} refresh={refresh} /> : !plan ? <Loading /> : <div className="fields wrap-anywhere">
      {localOnly
        ? <p>Core не нашёл область «{area.title}». Вы навсегда удалите из этого Harness запись об области{chats.length ? ', её чаты и вложения' : ''}.</p>
        : <p>Область «{area.title}» и её данные будут удалены без возможности восстановления.</p>}
      {plan.progressWarning && <ProgressNotice warning={plan.progressWarning} />}
      <div className="workspace-delete">
        {!!chats.length && <div><b>Чаты и вложения ({chats.length})</b><br />{chats.map(c => c.title).join(', ')}.
          {!!running.length && ' Работа агентов будет остановлена.'}</div>}
        {!!plan.resources?.length && <div><b>Окружения</b><br />{plan.resources.map(r => r.name).join(', ')}</div>}
        {!!plan.trees?.length && <div><b>Рабочие деревья и локальные ветки</b>
          {plan.trees.map(tree => <p key={tree.id}>{repositoryName(tree.repository)} · {tree.branch}
            <span className="text-muted"> · Изменено файлов {tree.changedFiles.length + tree.untrackedFiles.length}
              {' · '}Невлитых коммитов {tree.unmergedCommits}</span></p>)}
        </div>}
        {!!plan.returnTargets?.length && <div><b>Вернутся к другой версии</b>
          {plan.returnTargets.map(target => typeof target === 'string' ? <p key={target}>{target}</p>
            : <p key={target.key}>{target.name ? target.name + ' → ' + target.replacement : target.key}</p>)}
        </div>}
      </div>
      {[...(plan.warnings ?? []).filter(message => message !== plan.progressWarning?.message), ...(plan.blockers ?? [])].map(message =>
        <p key={message} className="text-caution">{message}</p>)}
      {!localOnly && <p className="text-muted">Удалённые ветки на GitHub и pull requests сохранятся.</p>}
      {failure && <p role="alert" className="text-danger">{failure}</p>}
      <div className="flex flex-wrap justify-end gap-2">
        <Button variant="outline" disabled={busy} onClick={close}>Отмена</Button>
        <Button variant="destructive" disabled={busy} onClick={remove}><Trash2 />
          {busy ? progress : !failure && running.length ? 'Остановить и удалить' : label}
        </Button>
      </div>
    </div>}
  </Modal>
}

export function ManageArea({ action, chats, areas, close, deleted, done }: {
  action: AreaAction; chats: Chat[]; areas: Workspace[]; close: () => void
  deleted: (area: Workspace) => void; done: (areaId?: string, chatId?: string) => void
}) {
  const { run, busy } = useAction()
  const area = 'area' in action ? action.area : undefined
  const chat = 'chat' in action ? action.chat : undefined
  const [name, rename] = useState((area?.title ?? chat?.title ?? '').slice(0, 120))
  const [selected, select] = useState('')
  const sources = useSources(action.type === 'create')
  if (action.type === 'complete') return <Modal title="Пока нельзя завершить область" close={close}>
    <div className="fields wrap-anywhere">
      <ProgressNotice warning={action.warning} />
      <p>{action.warning ? 'Закройте план и снова выберите «Завершить».' : 'Повторите попытку, когда план станет доступен.'}</p>
      <div className="flex justify-end">
        <Button variant="outline" onClick={close}>Понятно</Button>
      </div>
    </div>
  </Modal>
  if (action.type === 'delete') return <DeleteArea area={action.area}
    chats={chats.filter(c => c.workspaceId === action.area.id)} close={close} done={() => deleted(action.area)} />
  const addChat = action.type === 'attach'
  const options = addChat ? chats.filter(c => !c.workspaceId && c.status !== 'running')
    : action.type === 'add' ? areas.filter(a => !a.completed && !a.deleteRequestId && !a.pendingAppId && !a.pendingWorkflow) : null
  const title = { create: 'Новая рабочая область', rename: 'Переименовать область',
    attach: 'Добавить из чатов', add: 'Добавить в область' }[action.type]
  const valid = options ? options.some(option => option.id === selected)
    : !!name.trim() && sources.valid && (!sources.choices.length || !sources.error)
  return <Modal title={title} close={() => { if (!busy) close() }}>
    <form className="fields" onSubmit={event => {
      event.preventDefault()
      if (!valid) return
      void run(async () => {
        if (action.type === 'create') {
          const result = await api<{ id: string }>('workspaces', 'POST', { title: name.trim(), chatId: chat?.id })
          // Creating the area is already durable. Open it even if preparation
          // fails, so a retry never creates another area or moves the chat twice.
          try {
            for (const choice of sources.choices) {
              try { await attachSource(workspacePath(result.id), choice) }
              catch (error) {
                const cause = error instanceof Error ? ' ' + error.message : ''
                throw new Error('Область создана. Подключение остановлено на «' + choice.name + '».' + cause)
              }
            }
          } finally { done(result.id, chat?.id) }
        } else if (action.type === 'rename') {
          await api(workspacePath(action.area.id), 'PATCH', { title: name.trim() })
          done()
        } else {
          const areaId = area?.id ?? selected
          const chatId = chat?.id ?? selected
          await api(workspacePath(areaId), 'PATCH', { chatId })
          done(areaId, chatId)
        }
      })
    }}>
      {options ? options.length ? <label>{addChat ? 'Чат' : 'Рабочая область'}
        <Select required value={selected} onValueChange={select} placeholder="Выберите из списка"
          options={options.map(item => ({ value: item.id, label: item.title }))} />
      </label> : <p>{addChat ? 'Нет свободных чатов без активного запуска.' : 'Сначала создайте или откройте рабочую область.'}</p>
        : <label>Название<Input required disabled={busy} maxLength={120} value={name} onChange={event => rename(event.target.value)} /></label>}
      {action.type === 'create' && <SourcePicker sources={sources} multiple busy={busy} />}
      {(chat || addChat) && !!(options?.length ?? true) &&
        <p className="text-sm text-muted">Чат перейдёт в рабочую область вместе с историей. Отвязать его не получится.</p>}
      <div className="flex justify-end gap-2">
        <Button variant="outline" disabled={busy} onClick={close}>Отмена</Button>
        <Button type="submit" disabled={busy || !valid}>{options ? 'Добавить' : action.type === 'create'
          ? busy ? 'Создаём…' : 'Создать' : 'Сохранить'}</Button>
      </div>
    </form>
  </Modal>
}
