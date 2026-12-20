import { Fragment, useContext, useLayoutEffect, useRef, useState } from 'react'
import { AssistantText } from './AssistantText'
import { PromptPreview } from './PromptPreview'
import { Check, ChevronRight, CircleHelp, Download, History as Earlier, LoaderCircle, RotateCw, Terminal, X } from 'lucide-react'
import { api, attachmentFile, requestId } from './api'
import { useAction } from './data'
import { groupMessages, settingsOf } from './model'
import type { Catalog, History, Message } from './model'
import { MessageActions, RelatedChats, messageAnchor, revealMessage } from './Links'
import { NativeAgents, Recovery } from './NativeAgents'
import { Respond, decisionKey } from './Decisions'
import { Output } from './Output'
import { Playback, SpeakButton } from './Voice'
import { Button, cn, Directory, Logo, ProviderIcon } from './ui'

function Tools({ group, inspect }: { group: Message[]; inspect: () => void }) {
  const ms = group.reduce((sum, item) => sum + (item.durationMs ?? 0), 0)
  return <details className="tool text-[13px] text-muted">
    <summary className="flex cursor-pointer items-center gap-2">
      <Terminal />Вызовы инструментов · {group.length}
      {ms > 0 && <span className="tabular-nums" title="Сумма времени вызовов">· {ms < 1000 ? ms + ' мс' :
        (ms / 1000).toLocaleString('ru', { maximumFractionDigits: 1 }) + ' с'}</span>}
      {group.some(item => item.failed) && <X className="text-danger" aria-label="Есть ошибки" />}
      <ChevronRight className="caret size-3" />
    </summary>
    <div className="mt-2 rounded-lg border p-3">
    {group.map(item => <div key={item.id} className="flex items-center gap-2 py-1.5">
      {item.failed ? <X className="text-danger" aria-label="Ошибка" /> :
        item.state === 'running' ? <LoaderCircle className="motion-safe:animate-spin" aria-label="Выполняется" /> :
        item.state === 'unknown' ? <CircleHelp aria-label="Неизвестно" /> :
        <Check className="text-active" aria-label="Успешно" />}
      <code className="flex-1 truncate text-xs text-ink">{item.text}</code>
      {item.durationMs != null && <span className="text-xs tabular-nums">
        {item.durationMs >= 1000 ? (item.durationMs / 1000).toLocaleString('ru', { maximumFractionDigits: 2 }) + ' с' : item.durationMs + ' мс'}
      </span>}
    </div>)}
    <button className="mt-1 text-[13px] font-medium text-link hover:underline" onClick={inspect}>Диагностика сессии</button>
    </div>
  </details>
}

type SentProps = { message: Message; history: History; refresh: () => void }

function FailedDelivery({ message, history, refresh }: SentProps) {
  const { busy, run } = useAction()
  const [id] = useState(requestId)
  const [accepted, setAccepted] = useState(false)
  const { chat, queue } = history
  const paused = chat.paused && !history.recovery && chat.status === 'error'
  const retry = () => run(async () => {
    // The server owns the original prompt, attachments and selection. Reuse
    // this attempt's key if the acknowledgement is lost.
    const path = ['chats', chat.id, 'messages', message.id, 'retry'].map(encodeURIComponent).join('/')
    try {
      const result = await api<{ id: string; ok: boolean }>(path, 'POST', { requestId: id })
      if (result?.ok !== true || result.id !== chat.id) throw new Error('Harness не подтвердил повторную отправку.')
      setAccepted(true)
    } finally { refresh() }
  })
  if (accepted && message.retryable) return <p role="status" className="text-sm text-active">Сообщение добавлено в очередь.</p>
  return <div className="flex flex-wrap items-center gap-2 border-t pt-2 text-[13px] leading-5">
    <div role="status" className="min-w-0 flex-auto basis-44">
      <strong className="text-danger">Сообщение не отправлено.</strong>{' '}
      <span className="text-muted">{message.failureReason}</span>
      {paused && !!queue.length && history.messages.at(-1)?.id === message.id &&
        <p>«Продолжить» отправит только сообщения в очереди.</p>}
    </div>
    {message.retryable && paused && !queue.length &&
      <Button size="sm" variant="outline" disabled={busy} onClick={retry}>
        {busy ? <LoaderCircle className="motion-safe:animate-spin" /> : <RotateCw />}
        Отправить повторно
      </Button>}
  </div>
}

function Sent({ message, history, refresh, onToggle }: SentProps & { onToggle: () => void }) {
  const chat = history.chat.id
  const files = message.files ?? []
  const { busy, run } = useAction()
  const text = message.text === files.map(f => '📎 ' + f.name).join('\n') ? '' : message.text
  return <article className="user-message prose">
    {text && <PromptPreview text={text} appIds={message.appIds} onToggle={onToggle} />}
    {message.deliveryUnknown && <p role="status" className="mt-1 text-xs text-caution">
      Провайдер не подтвердил доставку. Повторно сообщение не отправлялось.
    </p>}
    {!!files.length && <div className={cn('flex flex-wrap gap-2', text && 'mt-2')}>
      {files.map(file => <button key={file.id} disabled={busy} title={'Скачать ' + file.name}
        className="flex min-w-0 items-center gap-2 rounded-lg border bg-paper px-2 py-1 text-sm hover:text-active disabled:opacity-60"
        onClick={() => run(async () => {
          const blob = await attachmentFile(chat, message.id, file)
          const link = document.createElement('a')
          const url = URL.createObjectURL(blob)
          link.href = url
          link.download = file.name
          link.click()
          window.setTimeout(() => URL.revokeObjectURL(url), 60000)
        })}>
        <Download /><span className="truncate">{file.name}</span>
      </button>)}
    </div>}
    {!message.deliveryUnknown && message.failureReason &&
      <FailedDelivery message={message} history={history} refresh={refresh} />}
  </article>
}

function IncomingDraft({ apps }: { apps: string[] }) {
  const directory = useContext(Directory)
  return <section className="flex flex-col gap-3 py-2">
    {apps.map(id => <div key={id} className="flex items-center gap-2 text-sm">
      <ProviderIcon appId={id} /><strong>{directory?.apps?.[id]?.name || id}</strong>
    </div>)}
    <h2 className="mt-1 text-[19px] font-semibold">Черновик из приложения</h2>
    <p className="text-sm text-muted">Проверьте текст и выберите исполнителя. Агент получит сообщение после отправки.</p>
  </section>
}

function localTime(raw?: string) {
  if (!raw) return
  const date = new Date(raw)
  if (Number.isFinite(date.getTime())) return date
}

function Author({ message, history, catalog }: { message: Message; history: History; catalog: Catalog }) {
  const directory = useContext(Directory)
  const job = message.job || message.id.split(':', 1)[0]
  const author = history.authors?.[job]
  const profile = catalog.profiles.find(p => p.id === author?.profileId)
  const connection = catalog.connections.find(c => c.id === author?.connectionId)
  const appId = author?.appId || connection?.appId
  const provider = connection?.provider || (appId && directory?.apps?.[appId]?.name)
  const time = localTime(message.createdAt || author?.firstObservedAt)
  return <div className="flex items-center gap-2.5">
    <ProviderIcon appId={appId} />
    <strong className="truncate">{profile?.name || provider || 'Агент'}</strong>
    {profile && provider && <span className="truncate text-[13px] text-muted">{provider}</span>}
    {time && <time className="text-xs text-muted" dateTime={time.toISOString()}
      title={(message.createdAt ? '' : 'Первое обновление запуска · ') + time.toLocaleString('ru')}>
      {time.toLocaleTimeString('ru', { hour: '2-digit', minute: '2-digit' })}
    </time>}
    <SpeakButton text={message.text} />
  </div>
}

type Options = { select: (chat: string, draft?: string) => void; inspect: () => void }

function Entry({ group, history, catalog, refresh, select, inspect, calls, onToggle }: Options & {
  onToggle: () => void
  group: Message[]; history: History; catalog: Catalog; refresh: () => void; calls?: Message[]
}) {
  const chatId = history.chat.id
  const first = group[0]
  if (first.role === 'tool') return <Tools group={group} inspect={inspect} />
  if (first.role === 'native') return <NativeAgents message={first} chat={chatId} running={history.chat.status === 'running'} />
  if (first.role === 'output' && first.output) return <Output chatId={chatId} output={first.output} />
  const actions = <MessageActions message={first} chat={history.chat} catalog={catalog} refresh={refresh} select={select} />
  if (first.role === 'user') return <div id={messageAnchor(first.id)} className="mine flex items-center justify-end gap-1.5">
    {actions}<Sent message={first} history={history} refresh={refresh} onToggle={onToggle} />
  </div>
  if (first.role === 'system') return <p className={cn('text-sm whitespace-pre-wrap text-muted', first.failed && 'text-danger')}>{first.text}</p>
  const live = history.live?.job
  const streaming = first.streaming === true && !first.failed && history.chat.status === 'running' &&
    !!live && (first.job ? first.job === live : first.id.startsWith(live + ':'))
  return <article id={messageAnchor(first.id)} className="space-y-3">
    <Author message={first} history={history} catalog={catalog} />
    {calls && <Tools group={calls} inspect={inspect} />}
    <AssistantText text={first.text} streaming={streaming} />
    {actions}
  </article>
}

function turn(message: Message) {
  return message.job || message.id.split(':', 1)[0]
}

function dayLabel(raw?: string) {
  const date = localTime(raw)
  if (!date) return
  if (date.toDateString() === new Date().toDateString()) return 'Сегодня'
  return date.toLocaleDateString('ru', { day: 'numeric', month: 'long', year: 'numeric' })
}

export function Timeline({ history, refresh, path, catalog, select, inspect, anchor, jump }: Options & {
  history?: History; path: string; refresh: () => void; catalog: Catalog
  anchor?: string; jump?: (id: string) => void
}) {
  const viewport = useRef<HTMLDivElement>(null)
  const column = useRef<HTMLDivElement>(null)
  const following = useRef(true)
  // Keep the cutoff stable as new turns arrive. A pin or a search hit
  // reveals older messages before we try to scroll to its DOM node.
  const [cutoff, expand] = useState(() => history?.messages.filter(m => m.role === 'user').at(-12)?.id)
  const start = cutoff && history ? Math.max(0, history.messages.findIndex(m => m.id === cutoff)) : 0
  const groups = history ? groupMessages(history.messages.slice(start)) : []
  let day: string | undefined
  useLayoutEffect(() => {
    const node = viewport.current
    if (!node || !column.current) return
    following.current = true
    // Both streaming words and media can grow independently of a history
    // refresh. Resizing the composer also changes the viewport height.
    const scroll = () => { if (following.current) node.scrollTop = node.scrollHeight }
    scroll()
    if (!window.ResizeObserver) return
    const observer = new ResizeObserver(scroll)
    observer.observe(column.current)
    observer.observe(node)
    return () => observer.disconnect()
  }, [history?.chat.id])
  useLayoutEffect(() => {
    if (!anchor || !history) return
    if (start && !document.getElementById(messageAnchor(anchor))) {
      expand(undefined)
      return
    }
    following.current = false
    revealMessage(anchor)
    jump?.('')
  }, [anchor, history, start, jump])
  const profile = history && settingsOf(catalog, history.chat).profile
  // A prompt can expand under the reader without firing a scroll event.
  function updateFollowing() {
    if (!viewport.current) return
    const { scrollHeight, scrollTop, clientHeight } = viewport.current
    following.current = scrollHeight - scrollTop - clientHeight < 8
  }
  return <Playback><div ref={viewport} className="chat-body" onScroll={updateFollowing}>
    {history ? <div ref={column} className="column">
      <RelatedChats history={history} select={select} />
      {history.draft && !history.messages.length && <IncomingDraft apps={history.draft.appIds} />}
      {start > 0 && <div className="thread-divider">
        <button className="flex items-center gap-1.5 hover:text-active" onClick={() => {
          following.current = false
          expand(undefined)
          if (cutoff) jump?.(cutoff)
        }}><Earlier />Предыдущие сообщения</button>
      </div>}
      {groups.map((group, index) => {
        const first = group[0]
        const next = groups[index + 1]?.[0]
        const previous = groups[index - 1]
        const withCalls = first.role === 'assistant' && previous?.[0].role === 'tool' && turn(previous[0]) === turn(first)
        if (first.role === 'tool' && next?.role === 'assistant' && turn(first) === turn(next)) return null
        const label = first.role === 'user' ? dayLabel(history.authors?.[first.id]?.firstObservedAt) : undefined
        const divider = label && day !== label && (!start || index > 0)
        if (label) day = label
        return <Fragment key={first.id}>
          {divider && <div className="thread-divider">{label}</div>}
          <Entry group={group} history={history} catalog={catalog} refresh={refresh} onToggle={updateFollowing}
            calls={withCalls ? previous : undefined} select={select} inspect={inspect} />
        </Fragment>
      })}
      <Recovery history={history} refresh={refresh} path={path} />
      {history.pending?.map(item => <Respond key={decisionKey(item)}
        decision={item} path={path} refresh={refresh} />)}
      {history.chat.status === 'running' && !history.messages.length &&
        <p className="text-sm text-muted">{profile?.name || 'Агент'} начинает работу…</p>}
    </div> : <div className="flex min-h-full flex-col items-center justify-center gap-3 p-6 text-center">
      <Logo className="size-12 rounded-xl" />
      <h2 className="text-[21px] font-semibold tracking-tight">С чего начнём?</h2>
      <p className="text-muted">Добавьте приложение через @ или выберите промпт через !</p>
    </div>}
  </div></Playback>
}
