import { Fragment, useState } from 'react'
import { ArrowDown, ArrowLeft, ArrowRight, ArrowUp, ArrowUpDown, ArrowUpRight, CalendarDays, ChevronRight,
  FileText, Folder, FolderGit2, MessageSquare, RefreshCw, Repeat2, ScanSearch, Sparkles, Terminal, X } from 'lucide-react'
import { Tooltip } from 'radix-ui'
import { ModelUsage, Measurements } from './ModelUsage'
import { useData } from './data'
import { type Usage, compareRows, describeTurns, filters, type Order, type RawTurn, type Turn } from './diagnosticModel'
import { Amount, CallState, CallTokens, Details } from './DiagnosticCall'
import { Select } from './controls'
import { Button, IconButton, Loading, Retry, cn } from './ui'
import { contextValue, count } from './Usage'
import './diagnostics.css'

export type { Metrics } from './Usage'
type ModelGroup = { provider?: string; model?: string; turns: number; reported: number; estimates: number; partial: number; usage: Usage; coverage: Record<string,number> }
type Workspace = { title: string; models?: ModelGroup[]; chats: { id: string; title: string; calls: number; turns: number; errors: number; tokens: number | null; estimated: boolean; reportedTokens?: number; estimatedTokens?: number; partialTurns?: number }[] }
type Report = { title: string; models?: ModelGroup[]; turns: RawTurn[]; more: boolean }
function observed(timestamp?: string) {
  if (!timestamp || Number.isNaN(Date.parse(timestamp))) return ''
  return new Date(timestamp).toLocaleString('ru', { dateStyle: 'short', timeStyle: 'short' })
}

const summaryColumns = { turns: 'Ходы', calls: 'Вызовы', errors: 'Ошибки' }
const stats = Object.keys(summaryColumns) as (keyof typeof summaryColumns)[]

type Options = {
  onAnalyze?: (draft: string) => void
  onChat?: (chat: string) => void
}

type Scope = { workspaceId: string } | { chatId: string; turnId?: string; fromTurnId?: string; toTurnId?: string }

function AnalysisButton({ scope, onAnalyze }: { scope: Scope; onAnalyze?: Options['onAnalyze'] }) {
  if (!onAnalyze) return null
  const subject = 'workspaceId' in scope ? 'рабочей области' : 'чата'
  const draft = `Проанализируй расход токенов и вызовы инструментов ${subject} через get_usage_statistics(${JSON.stringify(scope)}). Отдели счётчики провайдера от оценок. Найди объёмные ответы, повторы и ошибки. Предложи, как снизить расход. Ничего не меняй.`
  return <Button className="dg-analyze ml-auto" onClick={() => onAnalyze(draft)}><Sparkles />Анализ статистики</Button>
}

function Groups({ models }: { models?: ModelGroup[] }) {
  if (!models?.length) return null
  return <section className="mb-6">
    <h2 className="dg-title">Провайдеры и выбранные модели</h2>
    <div className="dg-data divide-y px-4 text-[13px]">
      {models.map((m,i) => <details key={i}>
        <summary className="cursor-pointer py-3"><strong>{m.model || 'Модель неизвестна'}</strong>
          {m.provider && ' · ' + m.provider} · ходов {m.turns}
          {m.usage.totalTokens != null && ' · от провайдера ' + count(m.usage.totalTokens)}
          {m.estimates > 0 && ' · оценка ≈ ' + count(m.estimates)}
          {m.partial > 0 && <span className="text-caution"> · неполных {m.partial}</span>}
        </summary>
        <div className="pb-4">
          <div className="text-muted">Ходов со счётчиками провайдера · {m.reported} из {m.turns}</div>
          <Measurements rows={[m.usage]} coverage={m.coverage} turns={m.turns} />
        </div>
      </details>)}
    </div>
  </section>
}

function WorkspaceReport({ id, select, onAnalyze }: Options & { id: string; select: (chat: string) => void }) {
  const { data, error, refresh } = useData<Workspace>('workspaces/' + encodeURIComponent(id) + '/diagnostics')
  if (error) return <Retry error={error} refresh={refresh} />
  if (!data) return <Loading />
  const chats = [...data.chats].sort((a, b) => (b.tokens ?? -1) - (a.tokens ?? -1))
  const total = (key: 'tokens' | keyof typeof summaryColumns) => chats.reduce((n, item) => n + (item[key] ?? 0), 0)
  const estimated = chats.some(chat => chat.estimated)
  return <>
    <div className="dg-controls flex flex-wrap items-center gap-2 text-muted">
      <FolderGit2 /><h2 className="min-w-0 flex-1 truncate">{data.title}</h2>
      <IconButton title="Обновить сводку" onClick={refresh}><RefreshCw /></IconButton>
      {chats.some(chat => chat.turns > 0) && <AnalysisButton scope={{ workspaceId: id }} onAnalyze={onAnalyze} />}
    </div>
    {!chats.length ? <p className="text-muted">В этой области пока нет чатов.</p> : <>
      <section className="dg-chart dg-summary" aria-label="Итого по рабочей области">
        <div className="dg-amount"><strong>{chats.some(c => c.tokens != null) ? (estimated ? '≈ ' : '') + count(total('tokens')) : 'Нет итога'}</strong> {chats.some(c => c.tokens != null) && 'токенов'}</div>
        <dl>{stats.map(key => <div key={key}>
          <dt>{summaryColumns[key]}</dt><dd className={cn(key === 'errors' && total(key) && 'text-danger')}>{count(total(key))}</dd>
        </div>)}</dl>
      </section>
      <Groups models={data.models} />
      {chats.some(c => c.partialTurns) && <p className="mb-3 text-xs text-caution">Есть неполные данные. Сумма включает только известные итоги ходов.</p>}
      <h2 className="dg-title">Чаты <span className="ml-1 text-[13px] font-normal text-muted">{chats.length}</span></h2>
      <div className="dg-data dg-list">
        <div className="dg-columns" aria-hidden><span>Чат</span><span>Токены</span>
          {stats.map(key => <span key={key}>{summaryColumns[key]}</span>)}
        </div>
        {chats.map(chat => <button key={chat.id} className="dg-columns" onClick={() => select(chat.id)}>
          <span className="dg-name"><MessageSquare /><b className="truncate">{chat.title}</b></span>
          {chat.turns ? <>
            <span className="dg-total">
              <span className="dg-meter" aria-hidden><i style={{ width: (chat.tokens ?? 0) / Math.max(1, chats[0].tokens ?? 0) * 100 + '%' }} /></span>
              <strong><span>Токены </span>{chat.tokens == null ? '—' : (chat.estimated ? '≈ ' : '') + count(chat.tokens)}</strong>
            </span>
            {stats.map(key => <span key={key} className={cn('dg-value', key === 'errors' && chat.errors && 'text-danger')}>
              <span>{summaryColumns[key]} </span>{count(chat[key])}
            </span>)}
          </> : <span className="dg-none">Нет данных</span>}
          <ChevronRight className="dg-next" />
        </button>)}
      </div>
      {estimated && <p className="mt-3 text-xs text-muted">≈ Включает оценки. Расход у провайдера может отличаться.</p>}
    </>}
  </>
}

function Chart({ turns, focus, pick }: { turns: Turn[]; focus: number; pick: (n: number) => void }) {
  const step = Math.max(1, Math.ceil(Math.max(...turns.map(t => t.total ?? 0)) / 4))
  const selected = turns.find(t => t.number === focus)
  const metrics = (selected ?? turns.at(-1))?.context
  const context = contextValue(metrics)
  const input = turns.reduce((n, t) => n + (t.input ?? 0), 0)
  const output = turns.reduce((n, t) => n + (t.output ?? 0), 0)
  const total = turns.reduce((n, t) => n + (t.total ?? 0), 0)
  const known = turns.some(t => t.total != null)
  const mark = turns.some(t => t.estimated) ? '≈ ' : ''
  const dates = [...new Set([observed(turns[0].observed), observed(turns.at(-1)?.observed)])].filter(Boolean)
  const hasCalls = turns.some(t => t.calls.length)
  return <section className="dg-chart" aria-label="Токены по ходам">
    <div className="flex flex-wrap items-center justify-between gap-2">
      <div>
        <div className="dg-amount"><strong>{known ? mark + count(total) : 'Нет итога'}</strong>{known && ' токенов'}</div>
        <div className="dg-note">{[mark ? 'С учётом оценок' : 'По данным провайдера', dates.join(' – ')].filter(Boolean).join(' · ')}</div>
      </div>
      <div className="dg-legend">
        {turns.some(t => t.input != null) && <span><i />Вход <b>{mark}{count(input)}</b></span>}
        {turns.some(t => t.output != null) && <span><i />Выход <b>{mark}{count(output)}</b></span>}
      </div>
    </div>
    <div className="dg-plot">
      <div className="dg-scale" aria-hidden>{[4, 3, 2, 1, 0].map(n => <span key={n}>{count(step * n)}</span>)}</div>
      <div className="min-w-0 grow overflow-x-auto">
        <div className="dg-bars">
          {[4, 3, 2, 1, 0].map(n => <i key={n} style={{ bottom: n * 25 + '%' }} />)}
          <Tooltip.Provider delayDuration={100}>
            {turns.map(turn => {
              const note = [observed(turn.observed), turn.estimated ? 'Оценка' : 'По данным провайдера',
                turn.state === 'failed' ? 'Ошибка запуска' : ''].filter(Boolean).join(' · ')
              return <Tooltip.Root key={turn.id}>
                <Tooltip.Trigger asChild>
                  <button className="dg-bar" aria-pressed={turn.number === focus}
                    aria-label={'Ход ' + turn.number + ' · ' + (turn.total == null ? 'Неполные данные' : count(turn.total) + ' токенов') + ' · ' + note}
                    onClick={() => pick(turn.number === focus ? 0 : turn.number)}>
                    <span className="dg-stack" style={{ height: (turn.total ?? 0) / step * 25 + '%' }}>
                      <span style={{ height: (turn.output ?? 0) / Math.max(1, turn.total ?? 0) * 100 + '%' }} />
                    </span>
                    <span className={cn('dg-tick', turn.state === 'failed' && 'text-danger')}>{turn.number}</span>
                  </button>
                </Tooltip.Trigger>
                <Tooltip.Portal>
                  <Tooltip.Content sideOffset={4} collisionPadding={8} className="z-40 min-w-36 rounded-lg border bg-paper px-3 py-2 text-[13px] shadow-lg">
                    <b>Ход {turn.number}</b><p className="text-muted">{note}</p>
                    {turn.input != null && <p>Вход <b className="float-right">{count(turn.input)}</b></p>}
                    {turn.output != null && <p>Выход <b className="float-right">{count(turn.output)}</b></p>}
                    {turn.total != null && <p>Всего <b className="float-right">{count(turn.total)}</b></p>}
                  </Tooltip.Content>
                </Tooltip.Portal>
              </Tooltip.Root>
            })}
          </Tooltip.Provider>
        </div>
      </div>
    </div>
    <div className="dg-chart-foot dg-note">
      <span>{selected ? 'Ход ' + selected.number + ' · ' + count(selected.calls.length) + ' вызовов' :
        hasCalls && 'Выберите ход на графике, чтобы увидеть его вызовы'}</span>
      {context && <span title={context.label}>Контекст {selected ? 'после хода' : 'в конце периода'} <b className="text-ink">{context.text}</b>
        {!!metrics?.max && metrics.used != null && <span aria-hidden className="dg-meter">
          <i style={{ width: Math.min(100, metrics.used / metrics.max * 100) + '%' }} />
        </span>}
      </span>}
    </div>
    {turns.some(t => !t.reported) && <p className="mt-2 text-xs text-muted">
      Без счётчиков оцениваем видимые сообщения токенизатором или по 4 байта на токен. История, инструменты и скрытый контекст в оценку не входят.
    </p>}
    {turns.some(t => t.partialUsage || t.total == null) && <p className="mt-2 text-xs text-caution">
      Неполные данные провайдера. В сумме учтены только доступные итоги ходов.</p>}
    {turns.some(t => t.calls.some(c => [c.args, c.result].some(part => part.clipped && part.size == null))) &&
      <p className="mt-2 text-xs text-caution">Для части вызовов исходный размер неизвестен.</p>}
    {turns.some(t => t.partial || t.calls.some(c => c.legacy)) &&
      <p className="mt-2 text-xs text-caution">Для части ходов сохранены неполные данные. Некоторые вызовы или их результаты могут отсутствовать.</p>}
  </section>
}

function Calls({ path, turns, focus, pick, jump, onAnalyze }: Options & {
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
    <div className="dg-title flex flex-wrap items-center gap-2.5">
      <h2>Вызовы инструментов</h2>
      {!!focus && <Button variant="ghost" size="sm" className="bg-selected text-active" onClick={() => pick(0)}>Ход {focus}<X /></Button>}
      <div className="dg-filters">
        {(Object.keys(filters) as (keyof typeof filters)[]).map(label => <button key={label}
          aria-pressed={filter === label} onClick={() => { setFilter(label); expand(0); setLimit(100) }}>
          {label} {count(all.filter(filters[label]).length)}
        </button>)}
      </div>
    </div>
    {!rows.length ? <p className="dg-data p-6 text-center text-muted">Нет вызовов для показа.</p> : <div className="dg-data">
      <Tooltip.Provider delayDuration={150}><table className="dg-calls">
        <thead><tr><th>Инструмент</th>{header('turn', 'Ход')}<th className="dg-state">Статус</th>
          {header('duration', 'Время')}{header('input', 'Вход')}{header('output', 'Выход')}{header('tokens', 'Токены')}</tr></thead>
        <tbody>
          {rows.slice(0,limit).map(call => {
            const open = expanded === call.sequence
            const Icon = /^(read_file|write_file|edit_file)$/.test(call.name) ? FileText : /^search/.test(call.name) ? ScanSearch :
              call.name === 'list_directory' ? Folder : Terminal
            const toggle = () => expand(open ? 0 : call.sequence)
            const duration = call.duration == null ? '—' : call.duration < 1_000 ? call.duration + ' мс' : count(call.duration / 1000) + ' с'
            return <Fragment key={call.sequence}>
              <tr className="dg-row" onClick={toggle} data-open={open} id={'diag-call-' + call.sequence}>
                <td><button className="w-full" aria-expanded={open} aria-label={call.name + ' · вызов №' + call.sequence}>
                  <ChevronRight className={cn('size-3.5', open && 'rotate-90')} /><Icon className="dg-tool-icon" />
                  <code className="truncate font-medium" title={call.name}>{call.name}</code>
                  {call.repeat && <Repeat2 aria-label="Повтор" className="size-3 text-muted" />}</button></td>
                <td className="dg-turn">{call.turn}</td><td className="dg-state"><CallState call={call} /></td>
                <td className="dg-duration">{duration}</td>
                <td className="dg-input"><Amount part={call.args} /></td>
                <td className="dg-output"><Amount part={call.result} /></td>
                <td className="dg-tokens font-semibold"><CallTokens call={call} /></td>
              </tr>
              {open && <tr><td className="dg-detail" colSpan={7}>
                <Details key={[call.id,call.state,call.input,call.output,call.cleared].join(':')} path={path} call={call} onAnalyze={onAnalyze} jump={n => {
                  setFilter('Все'); sort({key:'turn', dir:1}); setLimit(Math.max(n,100)); expand(n); jump(n)
                }} />
              </td></tr>}
            </Fragment>
          })}
        </tbody>
      </table></Tooltip.Provider>
      {limit < rows.length && <Button variant="ghost" className="w-full" onClick={() => setLimit(limit + 100)}>Показать ещё</Button>}
    </div>}
  </>
}

function SessionReport({ chatId, onChat, onAnalyze }: Options & { chatId: string }) {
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
  const selected = shown.find(turn => turn.number === focus)
  const scope = selected ? { chatId, turnId: selected.id } :
    period || cursor ? { chatId, fromTurnId: shown[0]?.id, toTurnId: shown.at(-1)?.id } : { chatId }
  const periodTitle = cursor || data.more ? 'Все ходы на странице' : 'Вся сессия'
  function navigate(next: string[]) {
    setPages(next)
    choose(0)
    pick(0)
  }
  return <>
    <div className="dg-controls flex flex-wrap items-center gap-2">
      {turns.length > 3 && <Select className="dg-period w-auto max-w-full font-medium" icon={<CalendarDays />}
        aria-label="Период" value={String(period)} onValueChange={value => { choose(Number(value)); pick(0) }}
        options={[
          { value: '0', label: periodTitle },
          ...(turns.length > 6 ? [{ value: '6', label: 'Последние 6 ходов' }] : []),
          { value: '3', label: 'Последние 3 хода' },
        ]} />}
      <Button variant="outline" className="dg-session min-w-0 shrink" onClick={() => onChat?.(chatId)}
        disabled={!onChat} title="Перейти к чату">
        <MessageSquare /><span className="truncate">{data.title}</span><ArrowUpRight />
      </Button>
      <IconButton title="Обновить диагностику" onClick={() => { pick(0); refresh() }}><RefreshCw /></IconButton>
      {!!turns.length && <AnalysisButton scope={scope} onAnalyze={onAnalyze} />}
    </div>
    {(data.more || cursor) && <div className="mt-3 flex flex-wrap items-center gap-2 text-xs text-muted">
      <Button variant="outline" size="sm" disabled={!data.more} onClick={() => navigate([...pages, turns[0].id])}>
        <ArrowLeft />Ранее</Button>
      <span className="mr-auto">Ходы на странице · {turns.length}</span>
      <Button variant="outline" size="sm" disabled={!cursor} onClick={() => navigate(pages.slice(0,-1))}>
        Позже<ArrowRight /></Button>
    </div>}
    {turns.length ? <>
      {!period && !focus && <Groups models={data.models} />}
      <h2 className="dg-title">Обзор · токены модели{(cursor || data.more) && " на странице"}</h2>
      <Chart turns={shown} focus={focus} pick={pick} />
      <ModelUsage className="mb-6" turns={selected ? [selected] : shown} path={path} />
      <p className="mb-2 text-xs text-muted">Объём аргументов и результатов измеряется отдельно от расхода модели. Ножницы обозначают сокращённую копию в диагностике.</p>
      <Calls onAnalyze={onAnalyze} key={cursor ?? 'latest'} path={path} turns={shown} focus={focus} pick={pick} jump={n => {
        pick(0); choose(0)
        requestAnimationFrame(() => document.getElementById('diag-call-' + n)?.scrollIntoView({block:'center'}))
      }} />
    </> : <p className="dg-chart text-center text-muted">Диагностика появится после первого ответа агента.</p>}
  </>
}

export function Diagnostics({ chatId, workspaceId, ...options }: Options & { chatId?: string; workspaceId?: string }) {
  const [active, select] = useState(chatId)
  return <section className="min-h-0 flex-1 overflow-y-auto bg-panel px-3 py-4 sm:px-6 sm:py-7">
    <div className="dg mx-auto max-w-[1100px]">
      {active ? <>
        {workspaceId && <button className="mb-3.5 inline-flex items-center gap-2 text-sm text-muted hover:text-ink"
          onClick={() => select(undefined)}><ArrowLeft />Сводка по области</button>}
        <SessionReport key={active} chatId={active} {...options} />
      </> : workspaceId && <WorkspaceReport id={workspaceId} select={select} onAnalyze={options.onAnalyze} />}
    </div>
  </section>
}
