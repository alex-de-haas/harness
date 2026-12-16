import { Fragment, useState } from 'react'
import { ArrowDown, ArrowLeft, ArrowRight, ArrowUp, ArrowUpDown, ArrowUpRight, CalendarDays, Check, ChevronDown, ChevronRight,
  CircleAlert, CircleHelp, FileText, Folder, FolderGit2, LoaderCircle, MessageSquare, RefreshCw, Repeat2, ScanSearch, Scissors, Sparkles, Terminal, X } from 'lucide-react'
import { Tooltip } from 'radix-ui'
import { useData } from './data'
import { compareRows, describeTurns, filters, type Order, type RawTurn, type Row, type Turn } from './diagnosticModel'
import { asSelection, settingsOf, type Catalog } from './model'
import { Button, IconButton, Loading, Modal, Retry, cn } from './ui'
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

const summaryColumns = { turns: 'Ходы', calls: 'Вызовы', errors: 'Ошибки' }
const stats = Object.keys(summaryColumns) as (keyof typeof summaryColumns)[]

function WorkspaceReport({ id, select }: { id: string; select: (chat: string) => void }) {
  const { data, error, refresh } = useData<Workspace>('workspaces/' + encodeURIComponent(id) + '/diagnostics')
  if (error) return <Retry error={error} refresh={refresh} />
  if (!data) return <Loading />
  const chats = [...data.chats].sort((a, b) => b.tokens - a.tokens)
  const total = (key: 'tokens' | keyof typeof summaryColumns) => chats.reduce((n, item) => n + item[key], 0)
  const estimated = chats.some(chat => chat.estimated)
  return <>
    <div className="flex items-center gap-2 text-muted">
      <FolderGit2 /><h2 className="mr-auto truncate">{data.title}</h2>
      <IconButton title="Обновить сводку" onClick={refresh}><RefreshCw /></IconButton>
    </div>
    {!chats.length ? <p className="text-muted">В этой области пока нет чатов.</p> : <>
      <section className="dg-chart dg-summary" aria-label="Итого по рабочей области">
        <div className="dg-amount"><strong>{estimated && '≈ '}{count(total('tokens'))}</strong> токенов</div>
        <dl>{stats.map(key => <div key={key}>
          <dt>{summaryColumns[key]}</dt><dd className={cn(key === 'errors' && total(key) && 'text-danger')}>{count(total(key))}</dd>
        </div>)}</dl>
      </section>
      <h2 className="dg-title">Чаты <span className="ml-1 text-[13px] font-normal text-muted">{chats.length}</span></h2>
      <div className="dg-data dg-list">
        <div className="dg-columns" aria-hidden><span>Чат</span><span>Токены</span>
          {stats.map(key => <span key={key}>{summaryColumns[key]}</span>)}
        </div>
        {chats.map(chat => <button key={chat.id} className="dg-columns" onClick={() => select(chat.id)}>
          <span className="dg-name"><MessageSquare /><b className="truncate">{chat.title}</b></span>
          {chat.turns ? <>
            <span className="dg-total">
              <span className="dg-meter" aria-hidden><i style={{ width: chat.tokens / Math.max(1, chats[0].tokens) * 100 + '%' }} /></span>
              <strong><span>Токены </span>{chat.estimated && '≈ '}{count(chat.tokens)}</strong>
            </span>
            {stats.map(key => <span key={key} className={cn('dg-value', key === 'errors' && chat.errors && 'text-danger')}>
              <span>{summaryColumns[key]} </span>{count(chat[key])}
            </span>)}
          </> : <span className="dg-none">Нет данных</span>}
          <ChevronRight className="dg-next" />
        </button>)}
      </div>
      {estimated && <p className="mt-3 text-xs text-muted">≈ Включает оценку по сохранённому тексту. Расход у провайдера может отличаться.</p>}
    </>}
  </>
}

function Chart({ turns, focus, pick }: { turns: Turn[]; focus: number; pick: (n: number) => void }) {
  const step = Math.max(1, Math.ceil(Math.max(...turns.map(t => t.total)) / 4))
  const selected = turns.find(t => t.number === focus)
  const metrics = (selected ?? turns.at(-1))?.context
  const context = contextValue(metrics)
  const input = turns.reduce((n, t) => n + t.input, 0)
  const output = turns.reduce((n, t) => n + t.output, 0)
  const mark = turns.some(t => t.estimated) ? '≈ ' : ''
  const dates = [...new Set([observed(turns[0].observed), observed(turns.at(-1)?.observed)])].filter(Boolean)
  const hasCalls = turns.some(t => t.calls.length)
  return <section className="dg-chart" aria-label="Токены по ходам">
    <div className="flex flex-wrap items-center justify-between gap-2">
      <div>
        <div className="dg-amount"><strong>{mark}{count(input + output)}</strong> токенов</div>
        <div className="dg-note">{[mark ? 'С учётом оценок' : 'По данным провайдера', dates.join(' – ')].filter(Boolean).join(' · ')}</div>
      </div>
      <div className="dg-legend">
        <span><i />Вход <b>{mark}{count(input)}</b></span>
        <span><i />Выход <b>{mark}{count(output)}</b></span>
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
                  <button className="dg-bar" aria-pressed={turn.number === focus} aria-disabled={!hasCalls}
                    aria-label={'Ход ' + turn.number + ' · ' + count(turn.total) + ' токенов · ' + note}
                    onClick={() => hasCalls && pick(turn.number === focus ? 0 : turn.number)}>
                    <span className="dg-stack" style={{ height: turn.total / step * 25 + '%' }}>
                      <span style={{ height: turn.output / Math.max(1, turn.total) * 100 + '%' }} />
                    </span>
                    <span className={cn('dg-tick', turn.state === 'failed' && 'text-danger')}>{turn.number}</span>
                  </button>
                </Tooltip.Trigger>
                <Tooltip.Portal>
                  <Tooltip.Content sideOffset={4} collisionPadding={8} className="z-40 min-w-36 rounded-lg border bg-paper px-3 py-2 text-[13px] shadow-lg">
                    <b>Ход {turn.number}</b><p className="text-muted">{note}</p>
                    <p>Вход <b className="float-right">{count(turn.input)}</b></p>
                    <p>Выход <b className="float-right">{count(turn.output)}</b></p>
                    <p>Всего <b className="float-right">{count(turn.total)}</b></p>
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
      Без статистики провайдера расход оценён по тексту сообщений и вызовов, по 4 байта на токен. История и скрытый контекст в оценку не входят.
    </p>}
    {turns.some(t => t.partial || t.calls.some(c => c.legacy)) &&
      <p className="mt-2 text-xs text-caution">Для части ходов сохранены неполные данные. Некоторые вызовы или их результаты могут отсутствовать.</p>}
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
    <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-muted">
      <strong className="break-all text-ink">{call.name}</strong>
      <span>Вызов №{call.sequence} · Ход {call.turn}</span>
      {call.duration != null && <span>{count(call.duration)} мс</span>}
      {call.child && <span>Нативный субагент</span>}
      {data.exitCode != null && <span>Код выхода {data.exitCode}</span>}
      {call.repeat && <button className="inline-flex items-center gap-1 text-link hover:underline" onClick={() => jump(call.repeat!)}>
        <Repeat2 />Повтор вызова №{call.repeat}</button>}
    </div>
    {call.truncated && <div className="text-xs text-caution">Данные вызова усечены.</div>}
    {[
      { title: 'Аргументы', size: call.input, text: args },
      { title: call.summary ? 'Результат · сводка команды' : 'Результат', size: call.output, text: data.output },
    ].map(({ title, size, text }) => <section key={title}>
      <h4 className="mb-1 font-medium">{title} <span className="ml-1 text-xs font-normal text-muted">{bytes(size)}</span></h4>
      <pre className="overflow-auto rounded-lg border bg-paper px-2.5 py-2 text-xs leading-4.5 whitespace-pre-wrap wrap-anywhere">{text ?? 'Нет данных'}</pre>
    </section>)}
    <div className="flex flex-wrap gap-x-5 gap-y-1 text-xs text-muted">
      {data.descriptorTokens != null && <span>Описание инструмента <b className="text-ink">≈ {count(data.descriptorTokens)} ток.</b></span>}
      {call.tokens != null && <span>Токены ответа <b className="text-ink">Оценка по объёму</b></span>}
    </div>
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
    <Icon aria-label={label} /><span className={cn('dg-label', call.state === 'completed' && !call.truncated && 'text-muted')}>{label}</span>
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
      <table className="dg-calls">
        <thead><tr><th>Инструмент</th>{header('turn', 'Ход')}<th className="dg-state">Статус</th>
          {header('duration', 'Время')}{header('output', 'Ответ')}{header('tokens', 'Токены')}</tr></thead>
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

type Options = {
  catalog: Catalog
  onAnalyze: (profileId: string, draft: string) => void
  onChat?: (chat: string) => void
}

function Analysis({ catalog, onAnalyze, title, turns, close }: Options & {
  title: string; turns: Turn[]; close: () => void
}) {
  const [id, choose] = useState('')
  const [task, edit] = useState('Найди повторные вызовы и случаи усечения. Предложи, как снизить расход токенов. Пока ничего не меняй.')
  const choices = catalog.profiles.map(profile => ({ profile, valid: settingsOf(catalog, asSelection(profile)).valid }))
  const calls = turns.flatMap(turn => turn.calls)
  function prepare() {
    // Keep payloads, descriptions and chat content out of the new prompt.
    const groups = new Map<string, Row[]>()
    for (const call of calls) {
      if (!groups.has(call.name)) groups.set(call.name, [])
      groups.get(call.name)!.push(call)
    }
    const totals = (items: Row[]) => [items.length, items.filter(filters.Ошибки).length,
      items.filter(filters.Усечения).length, items.filter(filters.Повторы).length].join(' / ')
    const rows = [...groups].sort((a, b) => b[1].length - a[1].length)
    const summary = [
      task.trim(), '',
      'Сводка по чату «' + title + '». Ходов · ' + turns.length + '. Токенов · ' +
        (turns.some(t => t.estimated) ? '≈ ' : '') + count(turns.reduce((sum, t) => sum + t.total, 0)) + '.',
      'Инструмент — вызовы / ошибки / усечения / повторы',
      'Всего — ' + totals(calls),
      ...rows.slice(0, 40).map(([name, items]) => JSON.stringify(name.slice(0, 160)) + ' — ' + totals(items)),
    ]
    if (rows.length > 40) summary.push('Показаны 40 самых частых инструментов из ' + rows.length + '.')
    if (turns.some(t => t.partial || t.calls.some(c => c.legacy))) summary.push('Часть данных недоступна.')
    onAnalyze(id, summary.join('\n'))
  }
  return <Modal title="Анализ инструментов" close={close}>
    <div className="fields">
      <label>Профиль
        <select value={id} onChange={event => choose(event.target.value)}>
          <option value="" disabled>Выберите профиль</option>
          {choices.map(({ profile, valid }) => <option key={profile.id} value={profile.id} disabled={!valid}>
            {profile.name}{valid ? '' : ' · Недоступен'}
          </option>)}
        </select>
      </label>
      {!choices.some(choice => choice.valid) && <p className="text-muted">Создайте профиль с доступным подключением в настройках.</p>}
      <div className="rounded-lg border bg-panel p-3 wrap-anywhere">
        <strong>{title}</strong>
        <p className="text-[13px] text-muted">Вызовов в сводке · {calls.length}. Аргументы и результаты команд не передаются.</p>
      </div>
      <label>Задание<textarea rows={3} value={task} onChange={event => edit(event.target.value)} /></label>
      <div className="flex flex-wrap justify-end gap-2">
        <Button variant="ghost" onClick={close}>Отмена</Button>
        <Button disabled={!task.trim() || !choices.some(c => c.profile.id === id && c.valid)} onClick={prepare}>
          <MessageSquare />Открыть черновик
        </Button>
      </div>
    </div>
  </Modal>
}

function SessionReport({ chatId, onChat, catalog, onAnalyze }: Partial<Options> & { chatId: string }) {
  const [pages, setPages] = useState<string[]>([])
  const [analyzing, analyze] = useState(false)
  const [focus, pick] = useState(0)
  const [period, choose] = useState(0)
  const path = 'chats/' + encodeURIComponent(chatId) + '/diagnostics'
  const cursor = pages.at(-1)
  const { data, error, refresh } = useData<Report>(path + (cursor ? '?before=' + encodeURIComponent(cursor) : ''))
  if (error) return <Retry error={error} refresh={refresh} />
  if (!data) return <Loading />
  const turns = describeTurns(data.turns)
  const shown = turns.slice(-period)
  const periodTitle = cursor || data.more ? 'Все ходы на странице' : 'Вся сессия'
  function navigate(next: string[]) {
    setPages(next)
    choose(0)
    pick(0)
  }
  return <>
    <div className="dg-controls flex flex-wrap items-center gap-2">
      {turns.length > 3 && <label className="dg-period">
        <CalendarDays />{period ? 'Последние ' + period + (period === 3 ? ' хода' : ' ходов') : periodTitle}<ChevronDown />
        <select aria-label="Период" value={period} onChange={event => {choose(+event.target.value); pick(0)}}>
          <option value="0">{periodTitle}</option>
          {turns.length > 6 && <option value="6">Последние 6 ходов</option>}
          <option value="3">Последние 3 хода</option>
        </select>
      </label>}
      <Button variant="outline" className="dg-session min-w-0 shrink" onClick={() => onChat?.(chatId)}
        disabled={!onChat} title="Перейти к чату">
        <MessageSquare /><span className="truncate">{data.title}</span><ArrowUpRight />
      </Button>
      <IconButton title="Обновить диагностику" onClick={() => { pick(0); refresh() }}><RefreshCw /></IconButton>
      {!!turns.length && onAnalyze && catalog && <Button className="dg-analyze ml-auto" onClick={() => analyze(true)}><Sparkles />Анализ профилем</Button>}
    </div>
    {analyzing && onAnalyze && catalog && <Analysis title={data.title} turns={focus ? shown.filter(t => t.number === focus) : shown}
      catalog={catalog} onAnalyze={onAnalyze} close={() => analyze(false)} />}
    {(data.more || cursor) && <div className="mt-3 flex flex-wrap items-center gap-2 text-xs text-muted">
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
    </> : <p className="dg-chart text-center text-muted">Диагностика появится после первого ответа агента.</p>}
  </>
}

export function Diagnostics({ chatId, workspaceId, ...options }: Partial<Options> & { chatId?: string; workspaceId?: string }) {
  const [active, select] = useState(chatId)
  return <section className="min-h-0 flex-1 overflow-y-auto bg-panel px-3 py-4 sm:px-6 sm:py-7">
    <div className="dg mx-auto max-w-[1100px]">
      {active ? <>
        {workspaceId && <button className="mb-3.5 inline-flex items-center gap-2 text-sm text-muted hover:text-ink"
          onClick={() => select(undefined)}><ArrowLeft />Сводка по области</button>}
        <SessionReport key={active} chatId={active} {...options} />
      </> : workspaceId && <WorkspaceReport id={workspaceId} select={select} />}
    </div>
  </section>
}
