import { useLayoutEffect, useRef } from 'react'
import { AssistantText } from './AssistantText'
import { Bot, Check, ChevronRight, CircleHelp, Download, LoaderCircle, Terminal, X } from 'lucide-react'
import { attachmentFile } from './api'
import { useAction } from './data'
import { groupMessages, settingsOf } from './model'
import type { Catalog, History, Message } from './model'
import { MessageActions, RelatedChats, messageAnchor } from './Links'
import { NativeAgents, Recovery } from './NativeAgents'
import { Respond } from './Decisions'
import { Output } from './Output'
import { SpeakButton } from './Voice'
import { cn } from './ui'

function Tools({ group, inspect }: { group: Message[]; inspect: () => void }) {
  return <details className="tool text-sm text-muted">
    <summary className="flex cursor-pointer items-center gap-2">
      <Terminal />Вызовы инструментов · {group.length}
      {group.some(item => item.failed) && <X className="text-danger" aria-label="Есть ошибки" />}
      <ChevronRight className="caret size-3" />
    </summary>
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
    <button className="mt-1 text-xs text-active hover:underline" onClick={inspect}>Диагностика сессии</button>
  </details>
}

function Sent({ message, chat }: { message: Message; chat: string }) {
  const files = message.files ?? []
  const { busy, run } = useAction()
  const text = message.text === files.map(f => '📎 ' + f.name).join('\n') ? '' : message.text
  return <article className="user-message">
    {text}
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
  </article>
}

type Options = { select: (chat: string, draft?: string) => void; inspect: () => void }

function Entry({ group, history, catalog, refresh, select, inspect }: Options & {
  group: Message[]; history: History; catalog: Catalog; refresh: () => void
}) {
  const chatId = history.chat.id
  const first = group[0]
  if (first.role === 'tool') return <Tools group={group} inspect={inspect} />
  if (first.role === 'native') return <NativeAgents message={first} chat={chatId} running={history.chat.status === 'running'} />
  if (first.role === 'output' && first.output) return <Output chatId={chatId} output={first.output} />
  const actions = <MessageActions message={first} chat={history.chat} catalog={catalog} refresh={refresh} select={select} />
  if (first.role === 'user') return <div id={messageAnchor(first.id)}><Sent message={first} chat={chatId} />{actions}</div>
  if (first.role === 'system') return <p className={cn('text-sm whitespace-pre-wrap text-muted', first.failed && 'text-danger')}>{first.text}</p>
  const live = history.live?.job
  const streaming = first.streaming === true && !first.failed && history.chat.status === 'running' &&
    !!live && (first.job ? first.job === live : first.id.startsWith(live + ':'))
  return <article id={messageAnchor(first.id)} className="space-y-3">
    <strong className="flex items-center gap-2">
      <span className="grid size-7 place-items-center rounded-lg border"><Bot /></span>Агент
      <SpeakButton text={first.text} />
    </strong>
    <AssistantText text={first.text} streaming={streaming} />
    {actions}
  </article>
}

export function Timeline({ history, refresh, path, catalog, select, inspect }: Options & {
  history?: History; path: string; refresh: () => void; catalog: Catalog
}) {
  const viewport = useRef<HTMLDivElement>(null)
  const column = useRef<HTMLDivElement>(null)
  const following = useRef(true)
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
  const profile = history && settingsOf(catalog, history.chat).profile
  return <div ref={viewport} className="min-h-0 flex-1 overflow-y-auto" onScroll={event => {
    const { scrollHeight, scrollTop, clientHeight } = event.currentTarget
    following.current = scrollHeight - scrollTop - clientHeight < 8
  }}>
    {history ? <div ref={column} className="column space-y-5 py-6 text-[15px] leading-relaxed wrap-anywhere">
      <RelatedChats history={history} select={select} />
      {groupMessages(history.messages).map(group => <Entry key={group[0].id} group={group} history={history}
        catalog={catalog} refresh={refresh} select={select} inspect={inspect} />)}
      <Recovery history={history} refresh={refresh} path={path} />
      {history.pending?.map(item => <Respond key={JSON.stringify([item.runId, item.generation, item.id, item.revision])}
        decision={item} path={path} refresh={refresh} />)}
      {history.chat.status === 'running' && !history.messages.length &&
        <p className="text-sm text-muted">{profile?.name || 'Агент'} начинает работу…</p>}
    </div> : <div className="flex min-h-full flex-col items-center justify-center gap-3 p-6 text-center">
      <div className="grid size-12 place-items-center rounded-2xl bg-selected text-active"><Bot className="size-6" /></div>
      <h2 className="text-xl font-semibold tracking-tight">Чем помочь?</h2>
    </div>}
  </div>
}
