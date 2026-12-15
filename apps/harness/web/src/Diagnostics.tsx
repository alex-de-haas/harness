import { Fragment, useState } from 'react'
import { ArrowDown, ArrowLeft, ArrowRight, ArrowUp, ArrowUpDown, Check, ChevronRight, CircleAlert, CircleHelp, LoaderCircle, MessageSquare, RefreshCw, Repeat2, Scissors, Terminal, X } from 'lucide-react'
import { useData } from './data'
import { compareRows, describeTurns, filters, type Order, type RawTurn, type Row, type Turn } from './diagnosticModel'
import { Button, IconButton, Loading, Retry, cn } from './ui'
import { contextValue, count } from './Usage'
import './diagnostics.css'

export type { Metrics } from './Usage'
type Workspace = { title: string; chats: { id: string; title: string; calls: number; turns: number; errors: number; tokens: number; estimated: boolean }[] }
type Report = { title: string; turns: RawTurn[]; more: boolean }
type Payload = { arguments: string | null; output: string | null; exitCode: number | null; descriptorTokens: number | null }

function bytes(size?: number | null) {
  return size == null ? '—' : size >= 1024 ? count(size / 1024) + ' КБ' : count(size) + ' Б'
}
function observed(timestamp?: string) {
  if (!timestamp || Number.isNaN(Date.parse(timestamp))) return ''
  return new Date(timestamp).toLocaleString('ru', { dateStyle: 'short', timeStyle: 'short' })
}

function WorkspaceReport({ id, select }: { id: string; select: (chat: string) => void }) {
  const { data, error, refresh } = useData<Workspace>('workspaces/' + encodeURIComponent(id) + '/diagnostics')
  if (error) return <Retry error={error} refresh={refresh} />
  if (!data) return <Loading />
  return <>
    <div className="flex items-center justify-between gap-2">
      <h2 className="truncate text-base font-semibold">{data.title}</h2>
      <IconButton title="Обновить сводку" onClick={refresh}><RefreshCw /></IconButton>
    </div>
    {!data.chats.length ? <p className="text-muted">В этой области пока нет чатов.</p> :
      <div className="divide-y rounded-xl border bg-paper">
        {data.chats.map(chat => <button key={chat.id} onClick={() => select(chat.id)}
          className="flex w-full items-center gap-2 p-4 text-left hover:bg-soft">
          <div className="min-w-0 flex-1">
            <h3 className="truncate font-medium">{chat.title}</h3>
            <div className="mt-1 flex flex-wrap gap-x-3 text-xs text-muted">
              <span>Ходы {count(chat.turns)}</span><span>Вызовы {count(chat.calls)}</span>
              {!!chat.errors && <span className="text-danger">Ошибки {count(chat.errors)}</span>}
            </div>
          </div>
          {!!chat.turns && <strong className="text-sm">{chat.estimated && '≈ '}{count(chat.tokens)} ток.</strong>}
          <ChevronRight className="text-muted" />
        </button>)}
      </div>}
    {data.chats.some(c => c.estimated) && <p className="text-xs text-muted">≈ Включает оценку по сохранённому тексту. Расход у провайдера может отличаться.</p>}
  </>
}

function Chart({ turns, focus, pick }: { turns: Turn[]; focus: number; pick: (n: number) => void }) {
  const max = Math.max(1, ...turns.map(t => t.total))
  const selected = turns.find(t => t.number === focus)
  const context = contextValue((selected ?? turns.at(-1))?.context)
  const input = turns.reduce((n, t) => n + t.input, 0)
  const output = turns.reduce((n, t) => n + t.output, 0)
  const mark = turns.some(t => t.estimated) ? '≈ ' : ''
  return <section className="space-y-4 rounded-xl border bg-paper p-4">
    <div className="flex flex-wrap items-baseline gap-x-5 gap-y-1">
      <h2 className="mr-auto text-base font-semibold">Токены · {mark}{count(input + output)}</h2>
      <span className="flex items-center gap-2 text-xs text-muted"><i className="size-2.5 rounded-xs bg-blue-600" />Вход {mark}{count(input)}</span>
      <span className="flex items-center gap-2 text-xs text-muted"><i className="size-2.5 rounded-xs bg-brand" />Ответ {mark}{count(output)}</span>
    </div>
    <div className="flex items-stretch gap-2">
      <div className="flex flex-col justify-between pb-6 text-right text-xs text-muted">
        <span>{count(max)}</span><span>{count(Math.floor(max / 2))}</span><span>0</span>
      </div>
      <div className="min-w-0 flex-1 overflow-x-auto">
        <div className="dg-bars">
          {turns.map(turn => {
            const description = ['Ход ' + turn.number, observed(turn.observed), 'Вход ' + count(turn.input), 'Ответ ' + count(turn.output),
              turn.estimated ? 'Оценка' : 'По данным провайдера', turn.state === 'failed' ? 'Ошибка запуска' : ''].filter(Boolean).join(' · ')
            return <button key={turn.id} aria-pressed={turn.number === focus} aria-label={description}
              onClick={() => pick(turn.number === focus ? 0 : turn.number)} title={description}>
              <span className="flex h-32 w-full max-w-10 flex-col justify-end">
                <i className="rounded-t bg-brand" style={{ height: turn.output / max * 100 + '%' }} />
                <i className="bg-blue-600" style={{ height: turn.input / max * 100 + '%' }} />
              </span>
              <span className={cn('pt-2 text-xs', turn.state === 'failed' && 'text-danger')}>{turn.number}</span>
            </button>
          })}
        </div>
      </div>
    </div>
    <div className="flex flex-wrap justify-between gap-2 border-t pt-3 text-xs text-muted">
      <span>{selected ? 'Ход ' + selected.number + ' · ' + count(selected.calls.length) + ' вызовов' : 'Выберите ход на графике, чтобы увидеть его вызовы'}</span>
      {context && <span title={context.label}>Контекст {selected ? 'после хода' : 'в конце периода'} <b className="text-ink">{context.text}</b></span>}
    </div>
    {turns.some(t => !t.reported) && <p className="text-xs text-muted">
      При отсутствии статистики провайдера оценка берётся из текста сообщений и вызовов, по 4 байта на токен. История и скрытый контекст в неё не входят.
    </p>}
    {turns.some(t => t.partial || t.calls.some(c => c.legacy)) &&
      <p className="text-xs text-caution">Для части ходов сохранены неполные данные. Некоторые вызовы или их результаты могут отсутствовать.</p>}
  </section>
}

function Details({ path, call, jump }: { path: string; call: Row; jump: (n: number) => void }) {
  const { data, error, refresh } = useData<Payload>(call.id == null ? null : path + '/' + call.id)
  if (call.legacy) return <p className="text-muted">Аргументы и результат этого вызова не сохранены.</p>
  if (error) return <Retry error={error} refresh={refresh} />
  if (!data) return <Loading />
  let args = data.arguments
  if (args) {
    try { args = JSON.stringify(JSON.parse(args), null, 2) } catch { /* clipped JSON stays plain text */ }
  }
  return <div className="space-y-3">
    <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-muted">
      <strong className="break-all text-ink">{call.name}</strong>
      <span>Вызов №{call.sequence} · Ход {call.turn}</span>
      {call.duration != null && <span>{count(call.duration)} мс</span>}
      {call.child && <span>Нативный субагент</span>}
      {data.exitCode != null && <span>Код выхода {data.exitCode}</span>}
      {call.repeat && <button className="inline-flex items-center gap-1 text-active" onClick={() => jump(call.repeat!)}>
        <Repeat2 />Повтор вызова №{call.repeat}</button>}
    </div>
    {call.truncated && <div className="text-xs text-caution">Данные вызова усечены.</div>}
    {[
      { title: 'Аргументы', size: call.input, text: args },
      { title: call.summary ? 'Результат · сводка команды' : 'Результат', size: call.output, text: data.output },
    ].map(({ title, size, text }) => <section key={title}>
      <h4 className="mb-1 text-xs font-medium">{title} <span className="ml-1 font-normal text-muted">{bytes(size)}</span></h4>
      <pre className="max-h-72 overflow-auto rounded-lg border bg-paper p-3 whitespace-pre-wrap wrap-anywhere">{text ?? 'Нет данных'}</pre>
    </section>)}
    {data.descriptorTokens != null && <span className="text-xs text-muted">Описание инструмента ≈ {count(data.descriptorTokens)} ток.</span>}
  </div>
}

function CallState({ call }: { call: Row }) {
  const [Icon, label, style] = call.state === 'failed' ? [CircleAlert, 'Ошибка', 'text-danger'] as const :
    call.state === 'cancelled' ? [X, 'Отменён', 'text-muted'] as const :
    call.truncated ? [Scissors, 'Усечён', 'text-caution'] as const :
    call.state === 'running' ? [LoaderCircle, 'Выполняется', 'text-muted'] as const :
    call.state === 'completed' ? [Check, 'Успешно', 'text-active'] as const :
      [CircleHelp, 'Неизвестно', 'text-muted'] as const
  return <span className={cn('inline-flex items-center gap-2', style)} title={label}>
    <Icon aria-label={label} /><span className="dg-label">{label}</span>
  </span>
}

function Calls({ path, turns, focus, pick, jump }: {
  path: string; turns: Turn[]; focus: number; pick: (n: number) => void; jump: (n: number) => void
}) {
  const [filter, setFilter] = useState<keyof typeof filters>('Все')
  const [order, sort] = useState<{ key: Order; dir: number }>({ key: 'tokens', dir: -1 })
  const [expanded, expand] = useState(0)
  const [limit, setLimit] = useState(100)
  const all = turns.filter(t => !focus || focus === t.number).flatMap(t => t.calls)
  const rows = all.filter(filters[filter]).sort((a, b) => compareRows(a, b, order.key, order.dir))
  function header(key: Order, title: string) {
    const active = order.key === key
    const Icon = !active ? ArrowUpDown : order.dir < 0 ? ArrowDown : ArrowUp
    return <th className={'dg-' + key} aria-sort={!active ? 'none' : order.dir < 0 ? 'descending' : 'ascending'}>
      <button onClick={() => sort({ key, dir: active ? -order.dir : key === 'turn' ? 1 : -1 })}>{title} <Icon className="size-3" /></button>
    </th>
  }
  return <>
    <div className="flex flex-wrap items-center gap-1">
      <h2 className="mr-auto pr-2 text-base font-semibold">Вызовы инструментов</h2>
      {!!focus && <Button variant="outline" size="sm" onClick={() => pick(0)}>Ход {focus}<X /></Button>}
      {(Object.keys(filters) as (keyof typeof filters)[]).map(label => <Button key={label} variant="ghost" size="sm"
        aria-pressed={filter === label} className={cn(filter === label && 'bg-selected text-active')}
        onClick={() => { setFilter(label); expand(0); setLimit(100) }}>
        {label} {count(all.filter(filters[label]).length)}
      </Button>)}
    </div>
    {!rows.length ? <p className="py-2 text-muted">Нет вызовов для показа.</p> : <div className="overflow-hidden rounded-xl border bg-paper">
      <table className="dg-calls">
        <thead><tr><th>Инструмент</th>{header('turn', 'Ход')}<th className="dg-state">Статус</th>
          {header('duration', 'Время')}{header('output', 'Ответ')}{header('tokens', 'Токены')}</tr></thead>
        <tbody>
          {rows.slice(0,limit).map(call => {
            const open = expanded === call.sequence
            const toggle = () => expand(open ? 0 : call.sequence)
            const duration = call.duration == null ? '—' : call.duration < 1_000 ? call.duration + ' мс' : count(call.duration / 1000) + ' с'
            return <Fragment key={call.sequence}>
              <tr className="dg-row" onClick={toggle} data-open={open} id={'diag-call-' + call.sequence}>
                <td><button className="w-full" aria-expanded={open} aria-label={call.name + ' · вызов №' + call.sequence}>
                  <ChevronRight className={cn('size-3', open && 'rotate-90')} /><Terminal className="dg-label" />
                  <code className="truncate font-medium" title={call.name}>{call.name}</code>
                  {call.repeat && <Repeat2 aria-label="Повтор" className="size-3 text-muted" />}</button></td>
                <td className="dg-turn">{call.turn}</td><td className="dg-state"><CallState call={call} /></td>
                <td className="dg-duration">{duration}</td><td className="dg-output">{bytes(call.output)}</td>
                <td className="dg-tokens font-semibold" title="Оценка по сохранённому результату · 4 байта на токен">
                  {call.tokens == null ? '—' : '≈ ' + count(call.tokens)}</td>
              </tr>
              {open && <tr><td className="dg-detail" colSpan={6}>
                <Details key={[call.id,call.state,call.input,call.output].join(':')} path={path} call={call} jump={n => {
                  setFilter('Все'); sort({key:'turn', dir:1}); setLimit(Math.max(n,100)); expand(n); jump(n)
                }} />
              </td></tr>}
            </Fragment>
          })}
        </tbody>
      </table>
      {limit < rows.length && <Button variant="ghost" className="w-full" onClick={() => setLimit(limit + 100)}>Показать ещё</Button>}
    </div>}
  </>
}

function SessionReport({ chatId, onChat }: { chatId: string; onChat?: (chat: string) => void }) {
  const [pages, setPages] = useState<string[]>([])
  const [focus, pick] = useState(0)
  const [period, choose] = useState(0)
  const path = 'chats/' + encodeURIComponent(chatId) + '/diagnostics'
  const cursor = pages.at(-1)
  const { data, error, refresh } = useData<Report>(path + (cursor ? '?before=' + encodeURIComponent(cursor) : ''))
  if (error) return <Retry error={error} refresh={refresh} />
  if (!data) return <Loading />
  const turns = describeTurns(data.turns)
  const shown = turns.slice(-period)
  function navigate(next: string[]) {
    setPages(next)
    choose(0)
    pick(0)
  }
  return <>
    <div className="flex flex-wrap items-center gap-2">
      <button className="mr-auto flex min-w-0 items-center gap-2 font-semibold" onClick={() => onChat?.(chatId)}
        disabled={!onChat} title="Перейти к чату">
        <MessageSquare /><span className="truncate">{data.title}</span>
      </button>
      {turns.length > 3 && <select aria-label="Период" value={period} className="w-auto!"
        onChange={event => {choose(+event.target.value); pick(0)}}>
        <option value="0">{cursor || data.more ? 'Все ходы на странице' : 'Вся сессия'}</option>
        {turns.length > 6 && <option value="6">Последние 6 ходов</option>}
        <option value="3">Последние 3 хода</option>
      </select>}
      <IconButton title="Обновить диагностику" onClick={() => { pick(0); refresh() }}><RefreshCw /></IconButton>
    </div>
    {(data.more || cursor) && <div className="flex flex-wrap items-center gap-2 text-xs text-muted">
      <Button variant="outline" size="sm" disabled={!data.more} onClick={() => navigate([...pages, turns[0].id])}>
        <ArrowLeft />Ранее</Button>
      <span className="mr-auto">Ходы на странице · {turns.length}</span>
      <Button variant="outline" size="sm" disabled={!cursor} onClick={() => navigate(pages.slice(0,-1))}>
        Позже<ArrowRight /></Button>
    </div>}
    {turns.length ? <>
      <Chart turns={shown} focus={focus} pick={pick} />
      <Calls key={cursor ?? 'latest'} path={path} turns={shown} focus={focus} pick={pick} jump={n => {
        pick(0); choose(0)
        requestAnimationFrame(() => document.getElementById('diag-call-' + n)?.scrollIntoView({block:'center'}))
      }} />
    </> : <p className="text-muted">Диагностика появится после первого ответа агента.</p>}
  </>
}

export function Diagnostics({ chatId, workspaceId, onChat }: {
  chatId?: string; workspaceId?: string; onChat?: (chat: string) => void
}) {
  const [active, select] = useState(chatId)
  return <section className="min-h-0 flex-1 overflow-y-auto bg-panel px-3 py-5 sm:px-6 sm:py-7">
    <div className="dg mx-auto max-w-[1100px] space-y-4">
      {active ? <>
        {workspaceId && <button className="inline-flex items-center gap-2 text-sm text-active"
          onClick={() => select(undefined)}><ArrowLeft />Сводка по области</button>}
        <SessionReport key={active} chatId={active} onChat={onChat} />
      </> : workspaceId && <WorkspaceReport id={workspaceId} select={select} />}
    </div>
  </section>
}
