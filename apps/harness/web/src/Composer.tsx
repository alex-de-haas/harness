import { useEffect, useRef, useState } from 'react'
import { Activity, ArrowUp, ChevronDown, Clock3, Play, RotateCw, Square, X } from 'lucide-react'
import { api, read, requestId, save } from './api'
import { useAction } from './data'
import { choice, different, initialTarget, isSend, settingsOf } from './model'
import type { Catalog, ContextMode, History, Queued, Selection } from './model'
import { Badge, Button, IconButton } from './ui'
import { Picker, Transfer } from './Selection'

// Undefined text follows Shell's draft. An explicit empty string is a local edit.
type Draft = { text?: string; selected?: Selection; mode: ContextMode; requestId: string; submittedMode?: ContextMode }
export const draftKey = (user: string, chat: string) => 'draft:' + encodeURIComponent(user) + ':' + chat

function loadDraft(key: string, incoming: string): Draft {
  let previous: Draft | undefined
  try { previous = JSON.parse(read(key) || 'null') } catch { /* Discard malformed storage. */ }
  if (!incoming) return previous ?? { mode: 'none', requestId: requestId() }
  const text = [previous?.text, incoming].filter(Boolean).join('\n\n')
  return { text, mode: 'none', requestId: requestId() }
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
  user: string; history?: History; catalog: Catalog; incoming: string
  refreshCatalog: () => void; openSettings: () => void; consume: () => void
  completed: (newId?: string) => void
}

export function Composer({ user, history, catalog, incoming, refreshCatalog, openSettings, consume, completed }: Props) {
  const chat = history?.chat
  const key = draftKey(user, chat?.id ?? '')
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
  const canSend = text.trim().length > 0 && valid && !busy
  const modify = (changes: Partial<Draft>) => {
    setDraft(current => ({ ...current, ...changes, submittedMode: undefined, requestId: requestId() }))
  }
  useEffect(() => {
    if (incoming) consume()
  }, [incoming, consume])
  const keepDraft = !!draft.selected || !!draft.text || (draft.text === '' && !!shell)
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
    void run(async () => {
      // Preserve the exact target and id on retries after a lost response.
      const context = draft.submittedMode ?? (switching ? draft.mode : 'none')
      setDraft({ ...draft, text, selected, submittedMode: context })
      const response = await api<{ id: string }>(chat ? path + '/messages' : path, 'POST', {
        ...choice(selected), text, requestId: draft.requestId,
        ...(chat ? { context } : {}),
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
    {switching && <Transfer mode={draft.mode} change={mode => modify({ mode })} />}
    {!valid && <div className="mb-1 flex items-center justify-between gap-2 text-sm text-caution">
      <span>{connection?.reason || (!catalog.connections.length ? 'Нет подключений. Настройте провайдера.' :
        'Выберите доступную модель или профиль.')}</span>
      <IconButton title="Обновить подключения" onClick={refreshCatalog}><RotateCw /></IconButton>
    </div>}
    <div className="editor">
      <textarea ref={textArea} rows={2} placeholder="Напишите сообщение…" aria-label="Сообщение"
        value={text} readOnly={busy} onChange={event => modify({ text: event.target.value })}
        onKeyDown={event => { if (isSend(event)) { event.preventDefault(); send() } }} />
      <div className="flex items-center gap-1">
        <div className="target">
          <Picker catalog={catalog} value={selected} change={selected => modify({ selected, mode: 'none' })}
            openSettings={openSettings} disabled={busy} />
        </div>
        {running && <IconButton title="Остановить агента" variant="outline" disabled={busy}
          onClick={() => action('stop', 'POST')}><Square className="size-3.5" /></IconButton>}
        <IconButton title="Отправить" variant="primary" onClick={send} disabled={!canSend}><ArrowUp /></IconButton>
      </div>
    </div>
    <div role="status" className="flex min-h-7 items-center gap-1.5 px-1 text-xs text-muted">
      {running && <><Activity className="live text-active" />Агент работает</>}
      {chat?.status === 'queued' && <><Clock3 />В очереди</>}
      {chat?.status === 'interrupted' && 'Работа остановлена'}
    </div>
  </div>
}
