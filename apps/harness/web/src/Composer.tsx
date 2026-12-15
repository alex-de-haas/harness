import { useEffect, useRef, useState } from 'react'
import { Activity, ArrowUp, ChevronDown, Clock3, Play, RotateCw, Square, X } from 'lucide-react'
import { api, read, requestId, save } from './api'
import { useAction } from './data'
import { choice, different, initialTarget, isSend, settingsOf } from './model'
import type { Catalog, ContextMode, History, Queued, Selection } from './model'
import { Badge, Button, IconButton } from './ui'
import { Picker, Transfer } from './Selection'
import { AttachedFiles, mentions, useInputMenu } from './InputMenu'
import type { Attachment } from './InputMenu'
import { Dictation } from './Voice'
import { UsageIndicator } from './Usage'
import './composer.css'

// Undefined text follows Shell's draft. An explicit empty string is a local edit.
type Draft = {
  fresh?: boolean
  text?: string; selected?: Selection; mode: ContextMode; requestId: string; submittedMode?: ContextMode
  appIds?: string[]; files?: Attachment[]
}
export const draftKey = (user: string, chat: string) => 'draft:' + encodeURIComponent(user) + ':' + chat

function loadDraft(key: string, incoming: string): Draft {
  let previous: Draft | undefined
  try { previous = JSON.parse(read(key) || 'null') } catch { /* Discard malformed storage. */ }
  if (!incoming) return previous ?? { mode: 'none', requestId: requestId() }
  const text = [previous?.text, incoming].filter(Boolean).join('\n\n')
  return { ...previous, text, mode: 'none', requestId: requestId(), submittedMode: undefined }
}

function Queue({ history, catalog, action, busy }: {
  history: History; catalog: Catalog; action: (path: string, method: string) => void; busy: boolean
}) {
  const { queue, chat } = history
  const [expanded, expand] = useState(true)
  return <section className="queue">
    <div className="flex items-center justify-between gap-2">
      <Button variant="ghost" size="sm" onClick={() => expand(!expanded)} aria-expanded={expanded}>
        <ChevronDown className={expanded ? '' : '-rotate-90'} />
        {chat.paused ? 'Очередь на паузе' : 'В очереди'}<Badge>{queue.length}</Badge>
      </Button>
      {chat.paused && <Button variant="outline" size="sm" disabled={busy} onClick={() => action('resume', 'POST')}>
        <Play />Продолжить
      </Button>}
    </div>
    {expanded && <ol className="divide-y">
      {queue.map((item: Queued, index) => {
        const { label, profile } = settingsOf(catalog, item)
        const prior = queue[index - 1] ?? chat
        const switching = !!prior.connectionId && different(item, prior)
        return <li key={item.id} className="flex items-center gap-2 py-1.5 pl-2">
          <span className="text-xs text-muted">{index + 1}</span>
          <div className="min-w-0 flex-1">
            <p className="truncate" title={item.text}>{item.text}</p>
            <p className="text-xs text-muted">{item.reason}</p>
            {switching && <p className="text-xs text-active">Смена исполнителя · {[profile?.name, label].filter(Boolean).join(' · ')}</p>}
          </div>
          <IconButton title={'Отменить сообщение ' + (index + 1)} size="xs" disabled={busy}
            onClick={() => action('queue/' + encodeURIComponent(item.id), 'DELETE')}><X /></IconButton>
        </li>
      })}
    </ol>}
  </section>
}

type Props = {
  inspect: () => void
  user: string; history?: History; catalog: Catalog; incoming: string; workspaceId?: string
  refreshCatalog: () => void; openSettings: () => void; consume: () => void
  completed: (newId?: string) => void
}

export function Composer(props: Props) {
  const key = draftKey(props.user, props.history?.chat.id ?? (props.workspaceId ? 'area:' + props.workspaceId : ''))
  return <Editor key={key} storageKey={key} {...props} />
}

function Editor({ history, catalog, workspaceId, incoming, refreshCatalog, openSettings, consume, completed, inspect, storageKey: key }: Props & { storageKey: string }) {
  const chat = history?.chat
  const [draft, setDraft] = useState(() => loadDraft(key, incoming))
  const shell = history?.draft
  const text = draft.text ?? (shell ? [...shell.appIds.map(id => '@' + id), shell.prompt].join('\n') : '')
  const previous = history?.queue.at(-1) ?? (chat?.connectionId || chat?.model ? chat : undefined)
  const selected = draft.selected ?? (previous ? choice(previous) : initialTarget(catalog.connections))
  const switching = !!previous && different(selected, previous)
  const { connection, valid } = settingsOf(catalog, selected)
  const textArea = useRef<HTMLTextAreaElement>(null)
  const { run, busy } = useAction()
  const path = chat ? 'chats/' + encodeURIComponent(chat.id) : 'chats'
  const running = chat?.status === 'running'
  const files = draft.files ?? []
  const appIds = mentions(text, draft.appIds ?? shell?.appIds ?? [])
  const [recording, setRecording] = useState(false)
  const modify = (changes: Partial<Draft>) => {
    setDraft(current => ({ ...current, ...changes, submittedMode: undefined, requestId: requestId() }))
  }
  const menu = useInputMenu({ ref: textArea, busy: busy || recording, appIds, files, change: modify })
  const locked = busy || menu.uploading || recording
  const canSend = (text.trim().length > 0 || files.length > 0) && valid && !locked
  useEffect(() => {
    if (incoming) consume()
  }, [incoming, consume])
  const keepDraft = !!draft.fresh || !!files.length || !!draft.selected || !!draft.text || (draft.text === '' && !!shell)
  useEffect(() => {
    save(key, keepDraft ? JSON.stringify(draft) : null)
  }, [key, draft, keepDraft])
  useEffect(() => {
    const field = textArea.current
    if (field) {
      field.style.height = 'auto'
      field.style.height = field.scrollHeight + 'px'
    }
  }, [text])
  const action = (suffix: string, method: string) => run(async () => {
    await api(path + '/' + suffix, method)
    completed()
  })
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
    {shell && draft.text === undefined && <p className="px-1 pb-2 text-sm text-muted">Черновик из приложения. Проверьте текст перед отправкой.</p>}
    {!!history?.queue.length && <Queue history={history} catalog={catalog} action={action} busy={busy} />}
    {(switching || draft.fresh) && <div className="flex items-start gap-1">
      <Transfer fresh={draft.fresh} mode={draft.mode} change={mode => modify({ mode })} />
      {draft.fresh && <IconButton title="Отменить новый контекст" disabled={locked} size="xs"
        onClick={() => modify({ fresh: false, mode: 'none' })}><X /></IconButton>}
    </div>}
    {!valid && <div className="mb-1 flex items-center justify-between gap-2 text-sm text-caution">
      <span>{connection?.reason || (!catalog.connections.length ? 'Нет подключений. Настройте провайдера.' :
        'Выберите доступную модель или профиль.')}</span>
      <IconButton title="Обновить подключения" onClick={refreshCatalog}><RotateCw /></IconButton>
    </div>}
    <div className="editor">
      <AttachedFiles items={files} busy={locked} discard={menu.discard} />
      <textarea ref={textArea} rows={2} placeholder="Напишите сообщение…" aria-label="Сообщение"
        value={text} readOnly={busy || recording} onChange={event => {
          modify({ text: event.target.value })
          menu.typed(event.target)
        }}
        onPaste={event => {
          const pasted = Array.from(event.clipboardData.files)
          if (pasted.length) { event.preventDefault(); void menu.upload(pasted) }
        }}
        onKeyDown={event => { if (!menu.key(event) && isSend(event)) { event.preventDefault(); send() } }} />
      <div className="compose-controls flex items-center gap-1">
        {menu.button}
        <div className="target">
          <Picker catalog={catalog} value={selected} change={selected => modify({ selected, mode: 'none' })}
            openSettings={openSettings} disabled={busy} />
        </div>
        <div className="compose-send flex items-center gap-1">
          <Dictation disabled={busy || menu.uploading} active={setRecording} insert={transcript => {
            const field = textArea.current
            if (!field) return
            const prefix = /\S$/.test(field.value.slice(0, field.selectionStart)) ? ' ' : ''
            const suffix = /^\S/.test(field.value.slice(field.selectionEnd)) ? ' ' : ''
            menu.insert(prefix + transcript + suffix, field.selectionStart, field.selectionEnd)
          }} />
          {running && <IconButton title="Остановить агента" variant="outline" disabled={busy}
            onClick={() => action('stop', 'POST')}><Square className="size-3.5" /></IconButton>}
          <IconButton title="Отправить" variant="primary" onClick={send} disabled={!canSend}><ArrowUp /></IconButton>
        </div>
      </div>
    </div>
    <div className="flex min-h-7 flex-wrap items-center gap-1.5 px-1 text-xs text-muted">
      <span role="status" className="flex items-center gap-1.5">
      {running && (chat.error || history?.recovery ? 'Проверяем состояние' : <><Activity className="live text-active" />Агент работает</>)}
      {chat?.status === 'queued' && <><Clock3 />В очереди</>}
      {chat?.status === 'interrupted' && 'Работа остановлена'}
      </span>
      {history && chat && <>
        {history.messages.length > 0 && !draft.fresh && !switching && <button className="hover:text-ink disabled:opacity-50"
          title="Следующее сообщение начнёт новую сессию провайдера. История чата сохранится."
          disabled={locked} onClick={() => modify({ fresh: true, mode: 'last' })}>Новый контекст</button>}
        <button className="ml-auto empty:hidden hover:text-ink" onClick={inspect}>
          <UsageIndicator chatId={chat.id} metrics={history.metrics} connectionId={chat.connectionId} />
        </button>
      </>}
    </div>
  </div>
}
