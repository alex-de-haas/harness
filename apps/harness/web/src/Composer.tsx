import { useEffect, useEffectEvent, useLayoutEffect, useRef, useState } from 'react'
import { Activity, ArrowRightLeft, ArrowUp, ChevronDown, Clock3, Pencil, Play, RefreshCcw, RotateCw, Settings2, Square, X } from 'lucide-react'
import { toast } from 'sonner'
import { api, HttpError, read, requestId, save, takeQueuedMessage } from './api'
import { useAction } from './data'
import { choice, different, initialTarget, isSend, settingsOf } from './model'
import type { Catalog, ContextMode, History, Queued, Selection } from './model'
import { Textarea } from './controls'
import { Badge, Button, IconButton } from './ui'
import { Picker, Transfer } from './Selection'
import { AttachedFiles, mentions, useInputMenu } from './InputMenu'
import type { Attachment } from './InputMenu'
import { Dictation } from './Voice'
import { UsageIndicator } from './Usage'
import './composer.css'

// Undefined text follows Shell's draft. An explicit empty string is a local edit.
type Draft = {
  pendingEdit?: { item: Queued; requestId: string }
  fresh?: boolean
  text?: string; selected?: Selection; mode: ContextMode; requestId: string; submittedMode?: ContextMode
  appIds?: string[]; files?: Attachment[]
}
export const draftKey = (user: string, chat: string) => 'draft:' + encodeURIComponent(user) + ':' + chat

function fit(field: HTMLTextAreaElement) {
  field.style.height = 'auto'
  field.style.height = field.scrollHeight + 'px'
}

function loadDraft(key: string, incoming: string, analysis?: boolean): Draft {
  if (analysis && incoming) return { text: incoming, mode: 'none', requestId: requestId() }
  let previous: Draft | undefined
  try { previous = JSON.parse(read(key) || 'null') } catch { /* Discard malformed storage. */ }
  if (!incoming) return previous ?? { mode: 'none', requestId: requestId() }
  const text = [previous?.text, incoming].filter(Boolean).join('\n\n')
  return { ...previous, text, mode: 'none', requestId: requestId(), submittedMode: undefined }
}

function queueReason(item: Queued, switching: boolean, running: boolean) {
  if (switching && item.reason === 'Смена исполнителя после текущего запуска') return ''
  if (item.reason !== 'Ожидает запуска') return item.reason
  if (!running) return ''
  if (item.awaitingLiveInput) return 'Агент пока не принимает сообщения'
  if (item.files?.length) return 'Файлы можно передать только в начале шага'
  if (item.appIds?.length) return 'Контекст приложений можно передать только в начале шага'
  return ''
}

function Queue({ history, catalog, action, busy, limits, edit, locked }: {
  history: History; catalog: Catalog; action: (path: string, method: string) => void; busy: boolean
  limits: () => void; edit: (item: Queued) => void; locked: boolean
}) {
  const { queue, chat } = history
  const [expanded, expand] = useState(true)
  const capacity = queue.some(item => item.reason === 'Достигнут лимит одновременных запусков')
  return <section className="turn-queue">
    <div className="flex flex-wrap items-center gap-2">
      <button className="queue-heading" style={chat.paused ? { minWidth: 'max-content' } : undefined}
        onClick={() => expand(!expanded)} aria-expanded={expanded}>
        <ChevronDown className={expanded ? '' : '-rotate-90'} />
        {chat.paused ? 'Очередь на паузе' : 'В очереди'}<Badge className="h-[18px] min-w-[18px] px-1 text-[11px] text-nav">{queue.length}</Badge>
        {!chat.paused && !capacity && !queue[0]?.awaitingLiveInput && chat.status === 'running' &&
          <span className="queue-hint truncate">По одному после текущего шага</span>}
      </button>
      {capacity && <IconButton title="Лимит одновременных запусков" size="xs" onClick={limits}><Settings2 /></IconButton>}
      {chat.paused && <Button variant="outline" size="sm" disabled={busy} onClick={() => action('resume', 'POST')}>
        <Play />{history.automaticStop ? 'Продолжить очередь' : 'Продолжить'}
      </Button>}
    </div>
    {expanded && <ol>
      {queue.map((item: Queued, index) => {
        const { label, profile } = settingsOf(catalog, item)
        const prior = queue[index - 1] ?? chat
        const switching = !!prior.connectionId && different(item, prior)
        const reason = queueReason(item, switching, chat.status === 'running')
        return <li key={item.id}>
          <span className="w-[17px] shrink-0 text-center text-xs text-muted">{index + 1}</span>
          <div className="min-w-0 flex-1">
            <p className="truncate" title={item.text}>{item.text}</p>
            {reason && <p className="text-xs text-muted">{reason}</p>}
            {switching && <p className="queue-switch"><ArrowRightLeft />Смена исполнителя · {[profile?.name, label].filter(Boolean).join(' · ')}</p>}
          </div>
          {item.editable && <IconButton title={'Редактировать сообщение ' + (index + 1)} size="xs" disabled={locked}
            onClick={() => edit(item)}><Pencil /></IconButton>}
          <IconButton className="queue-cancel" title={'Отменить сообщение ' + (index + 1)} size="xs" disabled={busy}
            onClick={() => action('queue/' + encodeURIComponent(item.id), 'DELETE')}><X /></IconButton>
        </li>
      })}
    </ol>}
  </section>
}

type Props = {
  inspect: () => void
  analysis?: boolean
  user: string; history?: History; catalog: Catalog; incoming: string; workspaceId?: string
  refreshCatalog: () => void; openSettings: (section?: string) => void; consume: () => void
  completed: (newId?: string) => void
}

export function Composer(props: Props) {
  const analysis = !props.history && props.analysis
  const key = draftKey(props.user, analysis ? 'analysis:' + (props.workspaceId ?? '')
    : props.history?.chat.id ?? (props.workspaceId ? 'area:' + props.workspaceId : ''))
  return <Editor key={key} storageKey={key} {...props} />
}

function Editor({ history: snapshot, catalog, workspaceId, incoming, refreshCatalog, openSettings, consume, completed, inspect, storageKey: key, analysis }: Props & { storageKey: string }) {
  const [taken, setTaken] = useState('')
  const history = snapshot && taken ? { ...snapshot, queue: snapshot.queue.filter(item => item.id !== taken) } : snapshot
  const chat = history?.chat
  const [draft, setDraft] = useState(() => loadDraft(key, incoming, !history && analysis))
  const shell = history?.draft
  const text = draft.text ?? (shell ? [...shell.appIds.map(id => '@' + id), shell.prompt].join('\n') : '')
  const previous = history?.queue.at(-1) ?? (chat?.connectionId || chat?.model ? chat : undefined)
  const selected = draft.selected ?? (previous ? choice(previous) : initialTarget(catalog.connections))
  const switching = !!previous && different(selected, previous)
  const { connection, valid } = settingsOf(catalog, selected)
  const textArea = useRef<HTMLTextAreaElement>(null)
  const { run, busy: working } = useAction()
  const { pendingEdit } = draft
  const busy = working || !!pendingEdit
  const path = chat ? 'chats/' + encodeURIComponent(chat.id) : 'chats'
  const running = chat?.status === 'running'
  const files = draft.files ?? []
  const appIds = mentions(text, draft.appIds ?? shell?.appIds ?? [])
  const [recording, setRecording] = useState(false)
  const modify = (changes: Partial<Draft>) => {
    setDraft(current => ({ ...current, ...changes, submittedMode: undefined, requestId: requestId() }))
  }
  const menu = useInputMenu({ ref: textArea, busy: busy || recording, appIds, files, change: modify, prompts: () => openSettings('prompts') })
  const locked = busy || menu.uploading || recording
  const direct = history?.liveInput && !switching && !draft.fresh && !files.length && !appIds.length
  const waiting = (running && !direct) || !!history?.queue.length || !!history?.delivering
  const canSend = (text.trim().length > 0 || files.length > 0) && valid && !locked
  const stop = chat?.paused && !history?.recovery && !running && history?.automaticStop
  const canPrepare = stop && stop.canContinue && !chat?.error && !waiting && !history?.pending?.length &&
    !text && !files.length && !appIds.length && !switching && !draft.fresh
  useEffect(() => {
    if (!incoming) return
    const field = textArea.current
    if (analysis && field) {
      field.focus()
      field.setSelectionRange(field.value.length, field.value.length)
    }
    consume()
  }, [analysis, incoming, consume])
  const keepDraft = !!pendingEdit || !!draft.fresh || !!files.length || !!draft.selected || !!draft.text || (draft.text === '' && !!shell)
  useEffect(() => {
    save(key, keepDraft ? JSON.stringify(draft) : null)
  }, [key, draft, keepDraft])
  useLayoutEffect(() => {
    const field = textArea.current
    if (!field) return
    // The same draft can move between a compact Shell panel and a desktop
    // conversation. Re-wrap even when only a sidebar has changed width.
    if (!window.ResizeObserver) return
    let width = field.offsetWidth
    const observer = new ResizeObserver(() => {
      if (width === field.offsetWidth) return
      width = field.offsetWidth
      fit(field)
    })
    observer.observe(field)
    return () => observer.disconnect()
  }, [])
  useLayoutEffect(() => {
    const field = textArea.current
    if (field) fit(field)
  }, [text])
  const action = (suffix: string, method: string) => run(async () => {
    await api(path + '/' + suffix, method)
    completed()
  })
  const edit = (item: Queued) => {
    if (locked || !item.editable) return
    if (text || files.length || appIds.length || draft.fresh) {
      toast.info('Сначала отправьте или очистите текущий черновик.')
      textArea.current?.focus()
      return
    }
    menu.close()
    // Verify the recovery copy before asking the server to remove the job.
    const next = { ...draft, pendingEdit: { item, requestId: requestId() } }
    const saved = JSON.stringify(next)
    save(key, saved)
    if (read(key) !== saved) {
      toast.error('Не удалось сохранить черновик. Сообщение осталось в очереди.')
      return
    }
    setDraft(next)
  }
  const resumeEdit = () => {
    if (!pendingEdit) return
    const { item, requestId: editId } = pendingEdit
    void run(async () => {
      try {
        await takeQueuedMessage(path, item.id, editId)
        setTaken(item.id)
        setDraft({
          text: [item.text, draft.text].filter(Boolean).join('\n\n'),
          files: item.files, appIds: item.appIds, selected: choice(item),
          mode: item.context ?? 'none', fresh: item.freshSession, requestId: requestId(),
        })
        requestAnimationFrame(() => {
          const field = textArea.current
          field?.focus()
          field?.setSelectionRange(item.text.length, item.text.length)
        })
      } catch (error) {
        // Only a definitive refusal rules out a committed edit with a lost receipt.
        if (error instanceof HttpError && [400, 404, 409, 413, 422].includes(error.status)) {
          setDraft({ ...draft, pendingEdit: undefined })
        }
        throw error
      } finally {
        completed()
      }
    })
  }
  const reconcileEdit = useEffectEvent(resumeEdit)
  useEffect(() => {
    if (!pendingEdit) return
    reconcileEdit()
    window.addEventListener('online', reconcileEdit)
    return () => window.removeEventListener('online', reconcileEdit)
  }, [pendingEdit])
  const send = () => {
    if (!canSend) return
    menu.close()
    void run(async () => {
      // Preserve the exact target and id on retries after a lost response.
      const context = draft.submittedMode ?? (switching || draft.fresh ? draft.mode : 'none')
      setDraft({ ...draft, text, selected, appIds, submittedMode: context })
      const response = await api<{ id: string }>(chat ? path + '/messages' : path, 'POST', {
        ...choice(selected), requestId: draft.requestId,
        text: text.trim() ? text : files.map(f => '📎 ' + f.name).join('\n'),
        ...(files.length ? { fileIds: files.map(f => f.id) } : {}),
        ...(appIds.length ? { appIds } : {}),
        ...(!chat && workspaceId ? { workspaceId } : {}),
        ...(chat ? { context } : {}),
        ...(chat && draft.fresh ? { freshSession: true } : {}),
      })
      const stored = read(key)
      if (stored && JSON.parse(stored).requestId === draft.requestId) save(key, null)
      setDraft({ text: '', mode: 'none', requestId: requestId() })
      completed(chat ? undefined : response.id)
      requestAnimationFrame(() => textArea.current?.focus())
    })
  }
  return <div className="column composer">
    {!valid && <div className="mb-1 flex items-center justify-between gap-2 text-sm text-caution">
      <span>{connection?.reason || (!catalog.connections.length ? 'Нет подключений. Настройте провайдера.' :
        'Выберите доступную модель или профиль.')}</span>
      <IconButton title="Обновить подключения" onClick={refreshCatalog}><RotateCw /></IconButton>
    </div>}
    {history?.delivering && <p role="status" title={history.delivering} className="mb-1 truncate text-sm text-muted">
      Проверяем доставку · {history.delivering}
    </p>}
    {stop && <section className="mb-2 flex flex-wrap items-center gap-2 rounded-xl border bg-panel p-3 text-sm">
      <div role="status" className="min-w-0 flex-auto basis-48">
        <strong className="text-caution">Агент остановлен автоматически.</strong>{' '}{stop.reason}
        {!stop.canContinue && <p>Перед продолжением проверьте исходное задание и уже внесённые изменения.</p>}
        {!!history?.queue.length && <p className="text-muted">Новые сообщения останутся в очереди до её запуска.</p>}
      </div>
      {canPrepare && <Button variant="outline" size="sm" disabled={locked} onClick={() => {
        modify({
          text: 'Сначала проверь текущее состояние задачи и уже внесённые изменения. Не повторяй выполненные действия. ' +
            'Если результат действия неизвестен, уточни у меня. Продолжи с первого невыполненного шага.',
        })
        textArea.current?.focus()
      }}>Подготовить сообщение</Button>}
    </section>}
    {!!history?.queue.length && <Queue history={history} catalog={catalog} action={action} busy={busy}
      edit={edit} locked={locked} limits={() => openSettings('runs')} />}
    {pendingEdit && <div role="status" className="mb-2 flex flex-wrap items-center gap-2 text-sm text-muted">
      {working ? 'Возвращаем сообщение в черновик…' : <>
        Не удалось подтвердить перенос в черновик.
        <Button variant="outline" size="sm" onClick={resumeEdit}>Повторить</Button>
      </>}
    </div>}
    {(switching || draft.fresh) && <div className="transfer-plan">
      <ArrowRightLeft className="text-active" />
      <Transfer fresh={draft.fresh} mode={draft.mode} change={mode => modify({ mode })} />
      <IconButton title={draft.fresh ? 'Отменить новый контекст' : 'Отменить смену исполнителя'} disabled={locked} size="xs"
        onClick={() => modify({ fresh: false, mode: 'none', ...(!draft.fresh && { selected: undefined }) })}><X /></IconButton>
    </div>}
    <div className="editor">
      <AttachedFiles items={files} busy={locked} discard={menu.discard} appIds={appIds}
        detach={id => modify({ appIds: appIds.filter(app => app !== id) })} />
      <Textarea ref={textArea} rows={1} placeholder={waiting ? 'Добавить сообщение в очередь…' : 'Напишите сообщение…'} aria-label="Сообщение"
        aria-controls={menu.choices} aria-activedescendant={menu.active}
        value={text} readOnly={busy || recording} onChange={event => {
          const value = event.target.value
          modify({ text: value, appIds: mentions(value, appIds) })
          menu.typed(event.target)
        }}
        onPaste={event => {
          const pasted = Array.from(event.clipboardData.files)
          if (pasted.length) { event.preventDefault(); void menu.upload(pasted) }
        }}
        onKeyDown={event => { if (!menu.key(event) && isSend(event)) { event.preventDefault(); send() } }} />
      <div className="compose-controls">
        {menu.button}
        <div className="target">
          <Picker catalog={catalog} value={selected} change={selected => modify({ selected, mode: 'none' })}
            openSettings={openSettings} disabled={busy} existing={!!previous} waiting={running || waiting} />
        </div>
        <div className="compose-send">
          <Dictation target={textArea} disabled={busy || menu.uploading} active={setRecording} insert={menu.insert} />
          {running && <IconButton title="Остановить агента" className="stop-run" variant="outline" disabled={working}
            onClick={() => action('stop', 'POST')}><Square /></IconButton>}
          <IconButton title={waiting ? 'Добавить в очередь' : 'Отправить'} aria-label="Отправить"
            className="send" variant="primary" onClick={send} disabled={!canSend}><ArrowUp /></IconButton>
        </div>
      </div>
    </div>
    <div className="composer-line">
      <span role="status" className="run-status">
      {running && (chat.error || history?.recovery ? 'Проверяем состояние' : <><Activity className="live text-active" />Агент работает</>)}
      {chat?.status === 'queued' && <><Clock3 />В очереди</>}
      {chat?.status === 'interrupted' && !stop && 'Работа остановлена'}
      </span>
      {history && chat && <>
        {history.messages.length > 0 && !draft.fresh && !switching && <button className="fresh-context" aria-label="Новый контекст"
          title="Новый контекст · Начать новую сессию провайдера, сохранив историю чата"
          disabled={locked} onClick={() => modify({ fresh: true, mode: 'last' })}><RefreshCcw /></button>}
        <button className="empty:hidden" onClick={inspect}>
          <UsageIndicator chatId={chat.id} metrics={history.metrics} connectionId={chat.connectionId} />
        </button>
      </>}
    </div>
  </div>
}
