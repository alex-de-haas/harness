import { useLayoutEffect, useRef } from 'react'
import Markdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { Bot, Check, ChevronRight, CircleHelp, Download, LoaderCircle, Terminal, X } from 'lucide-react'
import { attachmentFile } from './api'
import { useAction } from './data'
import { groupMessages, settingsOf } from './model'
import type { Catalog, History, Message } from './model'
import { Respond } from './Decisions'
import { Output } from './Output'
import { SpeakButton } from './Voice'
import { cn } from './ui'

function Tools({ group }: { group: Message[] }) {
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

const plugins = [remarkGfm]

function Entry({ group, chatId }: { group: Message[]; chatId: string }) {
  const first = group[0]
  if (first.role === 'tool') return <Tools group={group} />
  if (first.role === 'output' && first.output) return <Output chatId={chatId} output={first.output} />
  if (first.role === 'user') return <Sent message={first} chat={chatId} />
  if (first.role === 'system') return <p className={cn('text-sm whitespace-pre-wrap text-muted', first.failed && 'text-danger')}>{first.text}</p>
  return <article className="space-y-3">
    <strong className="flex items-center gap-2">
      <span className="grid size-7 place-items-center rounded-lg border"><Bot /></span>Агент
      <SpeakButton text={first.text} />
    </strong>
    <div className="prose">
      <Markdown remarkPlugins={plugins} skipHtml
        components={{ a: props => <a href={props.href} target="_blank" rel="noopener noreferrer">{props.children}</a>,
          img: props => <span>{props.alt}</span> }}>{first.text}</Markdown>
    </div>
  </article>
}

export function Timeline({ history, refresh, path, catalog }: {
  history?: History; path: string; refresh: () => void; catalog: Catalog
}) {
  const viewport = useRef<HTMLDivElement>(null)
  const column = useRef<HTMLDivElement>(null)
  const following = useRef(true)
  useLayoutEffect(() => {
    const node = viewport.current
    if (!node || !column.current) return
    // A media item can change size after the corresponding poll.
    const scroll = () => { if (following.current) node.scrollTop = node.scrollHeight }
    scroll()
    if (!window.ResizeObserver) return
    const observer = new ResizeObserver(scroll)
    observer.observe(column.current)
    return () => observer.disconnect()
  }, [history?.chat.id])
  const profile = history && settingsOf(catalog, history.chat).profile
  return <div ref={viewport} className="min-h-0 flex-1 overflow-y-auto" onScroll={event => {
    const { scrollHeight, scrollTop, clientHeight } = event.currentTarget
    following.current = scrollHeight - scrollTop - clientHeight < 80
  }}>
    {history ? <div ref={column} className="column space-y-5 py-6 text-[15px] leading-relaxed wrap-anywhere">
      {groupMessages(history.messages).map(group => <Entry key={group[0].id} group={group} chatId={history.chat.id} />)}
      {history.chat.error && <p role="alert" className="text-sm text-danger">{history.chat.error}</p>}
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
