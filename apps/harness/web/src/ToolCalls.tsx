import { useContext, useId, useLayoutEffect, useRef, useState } from 'react'
import { Check, ChevronRight, CircleAlert, CircleHelp, FileDiff, FilePenLine, Files, LoaderCircle,
  SquareTerminal, Terminal, Wrench, X } from 'lucide-react'
import type { Lines, Message } from './model'
import type { Payload } from './DiagnosticCall'
import { useData } from './data'
import { excerpt } from './diagnosticModel'
import { commandText, describeCall, duration, fileInput, parseInput, patchExcerpt, summarize } from './toolDisplay'
import { cn, Directory, Loading, Retry } from './ui'

function Delta({ lines, partial }: { lines?: Lines | null; partial?: boolean }) {
  if (!lines) return <span className="text-xs whitespace-nowrap text-muted">Нет данных</span>
  const { additions, deletions } = lines
  const label = 'Добавлено строк — ' + additions + '. Удалено строк — ' + deletions
  return <span className="call-delta" title={label}>
    <span className="sr-only">{label}</span>
    <span aria-hidden className={additions ? 'text-active' : 'font-normal text-muted'}>+{additions}</span>
    <span aria-hidden className={deletions ? 'text-danger' : 'font-normal text-muted'}>−{deletions}</span>
    {partial && <span className="text-xs font-normal text-muted">частично</span>}
  </span>
}

function Status({ item }: { item: Message }) {
  if (item.state === 'cancelled') return <X className="text-danger" aria-label="Отменено" />
  if (item.failed || item.state === 'failed') return <X className="text-danger" aria-label="Ошибка" />
  if (item.state === 'running') return <LoaderCircle className="text-link motion-safe:animate-spin" aria-label="Выполняется" />
  if (item.state === 'unknown') return <CircleHelp className="text-muted" aria-label="Статус неизвестен" />
  return <Check className="text-active" aria-label="Успешно" />
}

function FilesDetail({ changes, input }: { changes: NonNullable<Message['fileChanges']>; input: unknown }) {
  const single = changes.fileCount === 1
  const lines = single ? patchExcerpt(changes.files[0].kind, fileInput(input, 0)?.diff) : []
  return <>
    {changes.files.map((file, i) => <div key={i} className="flex items-start justify-between gap-2">
      <code className="min-w-0 wrap-anywhere text-ink" translate="no">{fileInput(input, i)?.path || file.path || 'Файл'}</code>
      {!single && <Delta lines={file.lines} />}
    </div>)}
    {changes.fileCount > changes.files.length && <p>Ещё файлов — {changes.fileCount - changes.files.length}</p>}
    {changes.partial && <p>В итог вошли только известные изменения.</p>}
    {!!lines.length && <div>
      <p className="mb-1">Фрагмент правки</p>
      <div className="overflow-hidden rounded-md border bg-paper text-xs text-ink">
        {lines.map((line, i) => <code key={i} translate="no"
          className={cn('block px-2 py-0.5 whitespace-pre-wrap wrap-anywhere', line[0] === '+' ? 'bg-active/10' : 'bg-danger/10')}>
          <b className={cn('mr-2', line[0] === '+' ? 'text-active' : 'text-danger')}>{line[0]}</b>{line.slice(1)}
        </code>)}
      </div>
    </div>}
  </>
}

function ResultText({ data, preview }: { data?: Payload; preview?: boolean }) {
  if (data?.output == null) return <p>{preview ? 'Ожидаем сохранения результата…' : 'Результат не сохранён.'}</p>
  if (!data.output) return <p>Нет вывода.</p>
  const pieces = excerpt(data.output, data.outputHeadBytes)
  return <pre className="max-h-60 overflow-auto whitespace-pre-wrap wrap-anywhere text-xs" translate="no">
    {pieces ? <>{pieces[0]}<span className="block py-1 text-caution">Часть данных пропущена</span>{pieces[1]}</> :
      <>{data.outputTruncated && <span className="block text-caution">Фрагмент результата</span>}{data.output}</>}
  </pre>
}

function CallDetail({ item, chat, index, retry, jump }: {
  item: Message; chat: string; index: number; retry: number; jump: () => void
}) {
  const { kind, title } = describeCall(item)
  const path = item.diagnosticId == null || item.cleared ? null :
    'chats/' + encodeURIComponent(chat) + '/diagnostics/' + item.diagnosticId
  const { data, error, refresh } = useData<Payload>(path)
  const cleared = item.cleared || data?.cleared
  const input = !cleared && !data?.inputTruncated && data?.inputHeadBytes == null ? parseInput(data?.arguments) : null
  const changes = item.fileChanges
  // Completed Codex patches can be available only in the result. Never
  // parse a clipped preview as JSON, even when its two ends happen to fit.
  const completeOutput = !data?.outputTruncated && data?.outputHeadBytes == null ? data?.output : null
  const patch = changes && !cleared && completeOutput && !fileInput(input, 0) ?
    { changes: completeOutput.split('\n').map(parseInput) } : input
  function result() {
    if (error) return <Retry error={error} refresh={refresh} />
    if (cleared) return <p>Подробности удалены при очистке диагностики.</p>
    if (item.state === 'running') return <p>Выполняется…</p>
    if (path && !data) return <Loading />
    if (!changes) return <ResultText data={data} preview={item.preview} />
    if (fileInput(patch, 0)?.diff != null) return null
    if (item.preview) return <p>Ожидаем сохранения правки…</p>
    return <p>{data?.inputTruncated || data?.outputTruncated ? 'Текст правки сохранён частично.' : 'Текст правки не сохранён.'}</p>
  }
  const action = changes?.fileCount === 1 ? changes.files[0].kind : null
  const heading = action === 'add' ? 'Создан файл' : action === 'delete' ? 'Удалён файл' :
    action === 'update' ? 'Изменён файл' : changes && changes.fileCount > 1 ? 'Изменено файлов — ' + changes.fileCount : title
  return <div className="my-1 space-y-1.5 rounded-md bg-panel px-3 py-2.5 text-nav">
    <div className="flex flex-wrap items-baseline gap-x-3 gap-y-1 text-xs text-muted">
      <strong className="text-[13px] text-ink">{heading}</strong>
      <span>Вызов №{index + 1}</span>
      {item.durationMs != null && <span>{duration(item.durationMs)}</span>}
      {data?.exitCode != null && <span>Код выхода {data.exitCode}</span>}
    </div>
    {changes ? <FilesDetail changes={changes} input={patch} /> :
      <code className="block whitespace-pre-wrap wrap-anywhere text-ink" translate="no">
        {kind === 'command' ? commandText(input) || item.commandLabel || item.text : item.text}
      </code>}
    {kind === 'file' && !changes && !item.failed && item.state !== 'running' &&
      <p>Число строк для этой правки не сохранилось.</p>}
    {result()}
    {retry >= 0 && <button className="text-link hover:underline" onClick={jump}>
      Перейти к повторному запуску №{retry + 1}
    </button>}
  </div>
}

type Props = { chat: string; group: Message[]; inspect: () => void; onResize: () => void; className?: string }

export function ToolCalls({ group, chat, inspect, onResize, className }: Props) {
  const directory = useContext(Directory)
  const { ms, errors, running, lines, partial } = summarize(group)
  const positions = new Map(group.map((item, index) => [item.id, index]))
  const [active, setActive] = useState<string>()
  const [expanded, setExpanded] = useState(false)
  const last = useRef({ expanded, active })
  // Re-evaluate scroll following before the timeline's ResizeObserver can
  // scroll a newly opened, long group past its own heading.
  useLayoutEffect(() => {
    if (last.current.expanded === expanded && last.current.active === active) return
    last.current = { expanded, active }
    onResize()
  }, [expanded, active, onResize])
  const buttons = useRef(new Map<string, HTMLButtonElement>())
  const prefix = useId()
  function jump(id: string) {
    setActive(id)
    const button = buttons.current.get(id)
    button?.focus({ preventScroll: true })
    button?.scrollIntoView?.({ block: 'nearest' })
  }
  return <details className={cn('tool min-w-0 text-[13px] text-muted tabular-nums', className)}
    open={expanded}
    onKeyDown={event => {
      if (event.key !== 'Escape') return
      event.stopPropagation()
      if (active) {
        buttons.current.get(active)?.focus()
        setActive(undefined)
      } else {
        setExpanded(false)
        event.currentTarget.querySelector('summary')?.focus()
      }
    }}>
    <summary className="flex min-h-7 cursor-pointer flex-wrap items-center gap-x-2 gap-y-0.5"
      onClick={event => {
        event.preventDefault()
        setActive(undefined)
        setExpanded(!expanded)
      }}>
      <span className="inline-flex items-center gap-1.5"><Terminal />Вызовы инструментов · {group.length}</span>
      {ms > 0 && <span className="whitespace-nowrap" title="Сумма времени вызовов">· {duration(ms, true)}</span>}
      <span className="inline-flex items-center gap-2">
        {running && <LoaderCircle className="text-link motion-safe:animate-spin" aria-label="Выполняется" />}
        {lines && <span className="inline-flex items-center gap-1.5 text-nav" title="Сумма по вызовам, включая повторные правки">
          <FileDiff /><Delta lines={lines} partial={partial} />
        </span>}
        {errors > 0 && <span className="inline-flex items-center gap-1 font-medium text-danger" title="Неудачные вызовы">
          <CircleAlert className="size-[15px]" /><span className="sr-only">Неудачных вызовов — </span>{errors}
        </span>}
        <ChevronRight className="caret size-3" />
      </span>
    </summary>
    <div className="mt-1.5 rounded-lg border px-1.5 pt-2 pb-1">
      <ol>
        {group.map((item, index) => {
          const { kind, title, source, label } = describeCall(item)
          const open = active === item.id
          const Icon = kind === 'file' ? ((item.fileChanges?.fileCount ?? 0) > 1 ? Files : FilePenLine) :
            kind === 'command' ? SquareTerminal : Wrench
          const retry = item.retryId ? positions.get(item.retryId) ?? -1 : -1
          const id = prefix + '-' + index
          return <li key={item.id}>
            <button type="button" className="call-row" aria-expanded={open} aria-controls={open ? id : undefined}
              ref={node => { if (node) buttons.current.set(item.id, node); else buttons.current.delete(item.id) }}
              onClick={() => setActive(open ? undefined : item.id)}>
              <Status item={item} />
              <Icon aria-label={title} className={kind === 'file' ? 'text-link' : kind === 'command' ? 'text-nav' : 'text-muted'} />
              <span className="flex min-w-0 flex-1 items-center gap-2">
                <code className="truncate" translate="no">{label}</code>
                {source && <span className="call-note truncate text-xs text-muted">{directory?.apps?.[source]?.name || source}</span>}
                <ChevronRight className="call-hint -ml-1 size-3 text-muted" />
              </span>
              {item.state === 'running' ? <span className="text-xs text-muted">Идёт…</span> :
                kind === 'file' && !item.failed ? <Delta lines={item.fileChanges?.lines} partial={item.fileChanges?.partial} /> :
                <span className="text-xs whitespace-nowrap text-muted">{item.durationMs != null ? duration(item.durationMs) : '—'}</span>}
            </button>
            {/* A live completion can precede the diagnostic write even when its ID is already known. */}
            {open && <div id={id}><CallDetail key={[item.state, item.diagnosticId, item.cleared, !!item.preview].join(':')}
              item={item} chat={chat} index={index} retry={retry} jump={() => jump(group[retry].id)} /></div>}
          </li>
        })}
      </ol>
      <div className="mt-1 border-t px-2 pt-1">
        <button className="min-h-7 font-medium text-link hover:underline" onClick={inspect}>Диагностика сессии</button>
      </div>
    </div>
  </details>
}
