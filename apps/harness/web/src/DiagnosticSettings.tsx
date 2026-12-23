import { useEffect, useState } from 'react'
import { Check, RefreshCw, Trash2 } from 'lucide-react'
import { toast } from 'sonner'
import { api } from './api'
import { useAction, useData } from './data'
import { bytes } from './diagnosticModel'
import { Input } from './controls'
import { Button, IconButton, Loading, Modal, Retry } from './ui'
import { count } from './Usage'

type Stats = { tokenizeTools?: boolean; automatic?: boolean; limitKiB?: number; days: number; bytes: number; calls: number; eligibleBytes: number; eligibleCalls: number }
const path = 'settings/diagnostics'
const age = (days: number) => count(days) + (days % 10 === 1 && days % 100 !== 11 ? ' дня' : ' дней')

function Volume({ title, size, calls }: { title: string; size: number; calls: number }) {
  return <div className="flex flex-wrap items-baseline justify-between gap-2 py-3">
    <dt>{title}</dt>
    <dd className="flex flex-wrap items-baseline gap-2 tabular-nums">
      <span className="text-[13px] text-muted">Вызовов · {count(calls)}</span>
      <strong title={count(size) + ' Б'}>{bytes(size)}</strong>
    </dd>
  </div>
}

export function DiagnosticSettings() {
  const { data, error, refresh } = useData<Stats>(path)
  const [stats, show] = useState<Stats>()
  const [edit, change] = useState<string>()
  const [tokenize, setTokenize] = useState<boolean>()
  const [auto, setAuto] = useState<boolean>()
  const [limit, setLimit] = useState<string>()
  const [confirm, ask] = useState<Stats>()
  const { run, busy } = useAction()
  useEffect(() => { if (data) show(data) }, [data])
  if (error) return <Retry error={error} refresh={refresh} />
  if (!stats) return <Loading />
  const days = Number(edit ?? stats.days)
  const tokenizeTools = tokenize ?? stats.tokenizeTools ?? false
  const automatic = auto ?? stats.automatic ?? false
  const limitKiB = Number(limit ?? stats.limitKiB ?? 8)
  const dirty = tokenizeTools !== !!stats.tokenizeTools || days !== stats.days || automatic !== !!stats.automatic || limitKiB !== (stats.limitKiB ?? 8)
  const valid = Number.isInteger(days) && days >= 1 && days <= 3650 && Number.isInteger(limitKiB) && limitKiB >= 1 && limitKiB <= 8
  const clear = () => run(async () => {
    if (!confirm || dirty || confirm.days !== stats.days) return
    try {
      show(await api<Stats>(path + '/clear', 'POST', { days: confirm.days, confirm: true }))
      toast.success('Старые данные вызовов очищены')
    } catch (problem) {
      refresh()
      throw problem
    } finally { ask(undefined) }
  })
  return <div className="fields">
    <form className="fields" onSubmit={event => {
      event.preventDefault()
      if (!valid || !dirty) return
      void run(async () => {
        show(await api<Stats>(path, 'PUT', { days, ...(tokenize != null && { tokenizeTools }), ...(auto != null && { automatic }), ...(limit != null && { limitKiB }) }))
        change(undefined)
        setTokenize(undefined)
        setAuto(undefined)
        setLimit(undefined)
        toast.success('Настройки диагностики сохранены')
      })
    }}>
      <div className="pref-heading">
        <h2>Диагностика</h2>
        <Button type="submit" disabled={busy || !valid || !dirty}><Check />Сохранить</Button>
      </div>
      <label className="flex items-center gap-2">
        <input type="checkbox" checked={tokenizeTools} disabled={busy} onChange={event => setTokenize(event.target.checked)} />
        Токенизировать тексты инструментов
      </label>
      <small>Только для новых ходов совместимых моделей. До 32 КиБ за ход вместе с сообщениями. Словарь загружается в память при первом подсчёте.</small>
      <p className="text-muted">Срок отсчитывается с завершения запуска. {automatic
        ? 'После сохранения Harness будет автоматически удалять старые тексты вызовов, включая уже сохранённые.'
        : 'Автоматического удаления нет. Можно очистить данные вручную.'}</p>
      <label className="flex items-center gap-2">
        <input type="checkbox" checked={automatic} disabled={busy} onChange={event => setAuto(event.target.checked)} />
        Автоматически удалять старые аргументы и результаты
      </label>
      <label>Лимит на аргументы и на результат, КиБ
        <Input type="number" min={1} max={8} required disabled={busy}
          value={limit ?? stats.limitKiB ?? 8} onChange={event => setLimit(event.target.value)} />
      </label>
      <small>Для новых данных сохраняются начало и конец текста. Провайдер может сократить его раньше.</small>
      <label>Возраст данных для очистки, дней
        <Input type="number" min={1} max={3650} step={1} required disabled={busy}
          value={edit ?? stats.days} onChange={event => change(event.target.value)} />
      </label>
      {dirty && <small>{valid ? 'Сохраните срок, чтобы пересчитать объём данных для очистки.' : 'Укажите целый срок от 1 до 3650 дней и лимит от 1 до 8 КиБ.'}</small>}
    </form>
    <section className="rounded-lg border bg-panel px-4 py-1">
      <div className="flex items-center justify-between gap-2 pt-2">
        <h3 className="font-semibold">Аргументы и результаты</h3>
        <IconButton title="Обновить объём данных" onClick={refresh} disabled={busy}><RefreshCw /></IconButton>
      </div>
      <dl className="divide-y">
        <Volume title="Всего сохранено" size={stats.bytes} calls={stats.calls} />
        <Volume title={'Старше ' + age(stats.days)} size={stats.eligibleBytes} calls={stats.eligibleCalls} />
      </dl>
    </section>
    <div className="flex flex-wrap items-center justify-between gap-3">
      <p className="min-w-40 flex-1 text-[13px] text-muted">История чатов и статистика вызовов сохранятся.</p>
      <Button variant="outline" className="text-danger" disabled={busy || dirty || !stats.eligibleCalls}
        onClick={() => ask(stats)}><Trash2 />Очистить данные</Button>
    </div>
    {confirm && <Modal title="Очистить данные вызовов?" close={() => { if (!busy) ask(undefined) }}>
      <p>Будут удалены аргументы и результаты вызовов из завершённых запусков старше {age(confirm.days)}.
        История чатов и статистика сохранятся. Отменить очистку нельзя.</p>
      <dl><Volume title="К удалению" size={confirm.eligibleBytes} calls={confirm.eligibleCalls} /></dl>
      <div className="mt-3 flex flex-wrap justify-end gap-2">
        <Button variant="ghost" onClick={() => ask(undefined)} disabled={busy}>Отмена</Button>
        <Button variant="destructive" disabled={busy || dirty || confirm.days !== stats.days} onClick={clear}>
          <Trash2 />{busy ? 'Очистка…' : 'Очистить'}
        </Button>
      </div>
    </Modal>}
  </div>
}
