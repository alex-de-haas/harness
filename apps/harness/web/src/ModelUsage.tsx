import { useState } from 'react'
import { useData } from './data'
import { type Turn, type Usage } from './diagnosticModel'
import { count } from './Usage'
import { Loading, Retry } from './ui'

const formats = {
  inputTokens: 'Вход', cachedInputTokens: 'Из кеша', cacheWriteInputTokens: 'Запись в кеш',
  outputTokens: 'Выход', reasoningOutputTokens: 'Рассуждения', totalTokens: 'Всего',
  webSearchRequests: 'Поиски', contextWindow: 'Окно контекста', maxOutputTokens: 'Предел ответа',
  durationMs: 'Запросы, мс', timeToFirstTokenMs: 'Первый токен, мс',
  loadNs: 'Загрузка, мс', promptEvalNs: 'Чтение, мс', evalNs: 'Генерация, мс', costUsd: 'Стоимость, USD',
}

export function Measurements({ rows, className, coverage, turns = rows.length }: { rows: Usage[]; className?: string; coverage?: Record<string,number>; turns?: number }) {
  const values = rows.map(r => ({ ...r, durationMs: r.durationMs ?? (r.durationNs == null ? undefined : r.durationNs / 1e6) }))
  const entries: [string, string, number][] = []
  for (const key of Object.keys(formats) as (keyof typeof formats)[]) {
    const present = values.flatMap(r => r[key] == null ? [] : [r[key]])
    if (!present.length || (values.length > 1 && ['contextWindow','maxOutputTokens','timeToFirstTokenMs'].includes(key))) continue
    const sum = present.reduce((a,b) => a+b, 0)
    entries.push([formats[key], key === 'costUsd' ? sum.toLocaleString('ru', { maximumFractionDigits: 8 })
      : count(key.endsWith('Ns') ? sum / 1e6 : sum), coverage?.[key] ?? present.length])
  }
  const cached = coverage ? [] : rows.filter(r => r.cachedInputTokens != null && r.inputTokens != null && r.cachedInputTokens <= r.inputTokens)
  const input = cached.reduce((n,r) => n + r.inputTokens!, 0)
  const read = cached.reduce((n,r) => n + r.cachedInputTokens!, 0)
  if (cached.length) entries.push(['Без чтения кеша', count(input-read), cached.length])
  if (input) entries.push(['Доля кеша', count(read * 100 / input) + '%', cached.length])
  const timed = coverage ? [] : rows.filter(r => r.evalNs && r.outputTokens != null)
  if (timed.length) entries.push(['Токенов/с', count(timed.reduce((n,r) => n + r.outputTokens!,0) * 1e9 /
    timed.reduce((n,r) => n + r.evalNs!,0)), timed.length])
  if (rows.length === 1 && rows[0].extra) {
    const labels: Record<string, string> = { cache5m: 'Кеш на 5 минут', cache1h: 'Кеш на час', webSearch: 'Поиск в сети', webFetch: 'Загрузка страниц' }
    const units: Record<string, string> = { tokens: 'ток.', count: 'шт.', ms: 'мс', bytes: 'Б', percent: '%' }
    for (const [key, metric] of Object.entries(rows[0].extra)) {
      entries.push([labels[key] ?? key, (metric.source === 'reported' ? '' : '≈ ') + count(metric.value) + ' ' + (units[metric.unit] ?? metric.unit), 1])
    }
  }
  if (!entries.length) return null
  return <dl className={'dg-measures ' + (className ?? '')}>
    {entries.map(([label, amount, available], i) => <div key={i}>
      <dt>{label}{available < turns && <span className="text-caution"> · {available} из {turns}</span>}</dt>
      <dd>{amount}</dd>
    </div>)}
  </dl>
}

function Requests({ path }: { path: string }) {
  const { data, error, refresh } = useData<{ requests: Usage[] }>(path)
  if (error) return <Retry error={error} refresh={refresh} />
  if (!data) return <Loading />
  if (!data.requests.length) return <p>Нет отдельных измерений.</p>
  return <ol className="divide-y">{data.requests.map((row,i) => <li className="py-3" key={i}>
    <strong>Запрос №{row.index ?? i + 1}</strong> {row.model} {row.partial && '· неполные данные'}
    <Measurements rows={[row]} />
  </li>)}</ol>
}

function TurnDetails({ turn, path }: { turn: Turn; path: string }) {
  const [open, toggle] = useState(false)
  const label = [turn.provider,turn.model].filter(Boolean).join(' · ')
  return <details onToggle={e => toggle(e.currentTarget.open)}>
    <summary className="cursor-pointer py-3">
      <strong>Ход {turn.number}</strong> {label && ' · ' + label}
      {turn.total != null && <span> · {turn.estimated && '≈ '}{count(turn.total)} ток.</span>}
      {turn.partialUsage && <span className="text-caution"> · неполные данные</span>}
      {turn.estimated && <span> · {turn.tokenized ? 'токенизатор' : 'оценка'}</span>}
      {!!turn.requests && <span> · запросов {turn.requests}</span>}
    </summary>
    {open && <div className="pb-3">
      {turn.usage && <Measurements rows={[turn.usage]} />}
      {turn.usage?.models?.map((row, i) => <div className="my-3" key={i}>
        <strong>{row.model}</strong><Measurements rows={[row]} />
      </div>)}
      {turn.estimated && <p className="text-muted">
        {turn.input != null && <>Вход ≈ {count(turn.input)} ({turn.localInput != null ? 'токенизатор' : 'оценка'}) </>}
        {turn.output != null && <>Выход ≈ {count(turn.output)} ({turn.localOutput != null ? 'токенизатор' : 'оценка'})</>}
      </p>}
      {turn.requestsTruncated && <p className="text-caution">Часть запросов недоступна.</p>}
      {turn.requests ? <Requests path={path + '/requests/' + encodeURIComponent(turn.id)} /> :
        <p className="text-muted">Нет разбивки по отдельным запросам.</p>}
    </div>}
  </details>
}

export function ModelUsage({ turns, path, className }: { turns: Turn[]; path: string; className?: string }) {
  const reported = turns.filter(t => t.reported)
  const fallback = turns.filter(t => t.estimated)
  return <section className={className} aria-label="Обращения к модели">
    <h2 className="dg-title">Обращения к модели</h2>
    <div className="dg-data divide-y px-4 text-[13px] break-words">
      {!!reported.length && <div className="py-3">
        <strong>По данным провайдера · {reported.length} из {turns.length} ходов</strong>
        <Measurements rows={reported.map(t => ({ ...t.usage, inputTokens: t.input ?? undefined,
          outputTokens: t.output ?? undefined, totalTokens: t.total ?? undefined }))} />
      </div>}
      {!!fallback.length && <p className="py-3 text-muted">Оценка · ходов {fallback.length} · ≈ {count(fallback.reduce((n,t) => n+(t.total ?? 0),0))} ток.</p>}
      {turns.map(turn => <TurnDetails key={turn.id} path={path} turn={turn} />)}
    </div>
  </section>
}
