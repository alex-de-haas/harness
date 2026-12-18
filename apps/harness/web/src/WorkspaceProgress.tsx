import { useState } from 'react'
import {
  ArrowUpRight, ChevronDown, Circle, CircleCheck, CircleDashed, CirclePause,
  CircleArrowRight, MessageCircleQuestion, MessagesSquare, RefreshCw,
} from 'lucide-react'
import { useData } from './data'
import { progressCounts, progressGroups, type ProgressSnapshot, type ProgressStep, type WorkspaceProgress } from './progress'
import { cn, IconButton } from './ui'
import { workspacePath } from './workspaces'
import './progress.css'

const statuses = {
  pending: { icon: Circle, label: 'В очереди', tone: 'text-muted' },
  in_progress: { icon: CircleDashed, label: 'В работе', tone: 'text-link' },
  waiting_for_input: { icon: MessageCircleQuestion, label: 'Нужен ответ', tone: 'text-caution' },
  blocked: { icon: CirclePause, label: 'Заблокировано', tone: 'text-danger' },
  completed: { icon: CircleCheck, label: 'Выполнено', tone: 'text-active' },
  skipped: { icon: CircleArrowRight, label: 'Пропущено', tone: 'text-muted' },
}

type OpenChat = (id: string) => void

function Reporter({ actor, openChat }: { actor: NonNullable<ProgressStep['actor']>; openChat: OpenChat }) {
  const { chatId, chatTitle, sessionId, appId, label } = actor
  const name = chatTitle || label || (sessionId ? 'Сессия ' + sessionId.slice(0, 8) : appId)
  if (!name) return null
  const title = [name, appId, sessionId].filter(Boolean).join(' · ')
  const content = <><MessagesSquare /><span className="truncate">{name}</span></>
  return chatId
    ? <button className="plan-actor text-link" title={title} aria-label={'Открыть чат «' + name + '»'}
        onClick={() => openChat(chatId)}>{content}<ArrowUpRight /></button>
    : <span className="plan-actor text-muted" title={title}>{content}</span>
}

function Updated({ date }: { date: string }) {
  const value = new Date(date)
  if (Number.isNaN(value.getTime())) return null
  return <time dateTime={date} className="text-xs text-muted" title={value.toLocaleString('ru')}>
    Обновлено {value.toLocaleString('ru', { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' })}
  </time>
}

function Step({ step, openChat }: { step: ProgressStep; openChat: OpenChat }) {
  const { status, actor, result, nextAction } = step
  const { icon: Icon, label, tone } = statuses[status] ?? statuses.pending
  const attention = status === 'blocked' || status === 'waiting_for_input'
  const current = attention || status === 'in_progress'
  const details = !!(result || nextAction || (current && step.updatedAt) || (!current && actor))
  const [toggle, setToggle] = useState<boolean>()
  const open = details && (toggle ?? attention)
  const heading = <>
    <Icon className={cn('mt-0.5', tone)} aria-hidden />
    <span className={cn('min-w-0 flex-1', current ? 'font-medium' : 'text-nav')}>{step.title}</span>
    {details && <ChevronDown className={cn('mt-0.5 size-3.5 text-muted', open && 'rotate-180')} aria-hidden />}
    {!current && status !== 'skipped' && <span className="sr-only">{label}</span>}
  </>
  return <li className="plan-step">
    {details ? <button className="plan-row" aria-expanded={open} onClick={() => setToggle(!open)}>{heading}</button>
      : <div className="plan-row">{heading}</div>}
    {(current || status === 'skipped' || (open && actor)) && <div className="plan-meta">
      {(current || status === 'skipped') && <span className={cn('font-medium', tone)}>{label}</span>}
      {actor && (current || open) && <Reporter actor={actor} openChat={openChat} />}
    </div>}
    {open && <div className={cn('plan-note', tone)}>
      {result && <p className="text-nav">{result}</p>}
      {nextAction && <p className="text-ink"><b className="block">Следующий шаг</b>{nextAction}</p>}
      {step.updatedAt && !attention && <Updated date={step.updatedAt} />}
    </div>}
  </li>
}

function Steps({ phase, steps, openChat }: { phase: string; steps: ProgressStep[]; openChat: OpenChat }) {
  const { finished, total, remaining } = progressCounts(steps)
  const list = <ol>{steps.map(step => <Step key={step.id + ':' + step.status} step={step} openChat={openChat} />)}</ol>
  if (!phase) return list
  const started = steps.some(step => step.status !== 'pending')
  return <details className="plan-phase" open={started && remaining > 0}>
    <summary>
      <ChevronDown className="size-3.5" />
      <span className="min-w-0 flex-1">{phase}</span>
      <span className="text-xs font-normal tabular-nums text-muted">{finished} / {total}</span>
    </summary>
    {list}
  </details>
}

function Plan({ plan, openChat }: { plan: WorkspaceProgress; openChat: OpenChat }) {
  const [expanded, expand] = useState(true)
  const { completed, skipped, finished, remaining, total, active, blocked, waiting } = progressCounts(plan.steps)
  const count = 'Выполнено ' + completed + ' из ' + total
  return <>
    <h3 className="workspace-label">
      <button className="plan-toggle" aria-expanded={expanded} onClick={() => expand(!expanded)}>
        Прогресс <span className="ml-auto text-xs font-medium tracking-normal text-nav normal-case tabular-nums">{count}</span>
        <ChevronDown className={cn('size-3.5', expanded && 'rotate-180')} />
      </button>
    </h3>
    {expanded && <p className="text-sm leading-5 font-semibold">{plan.goal}</p>}
    <div className="plan-meter" role="progressbar" aria-label="Прогресс плана" aria-valuenow={finished}
      aria-valuemax={total} aria-valuetext={count + (skipped ? ', пропущено ' + skipped : '')}
      style={{ gap: total > 48 ? 0 : total > 24 ? 1 : 3 }}>
      {plan.steps.map(step => <span key={step.id} data-state={step.status}
        title={step.title + ' · ' + (statuses[step.status]?.label ?? step.status)} />)}
    </div>
    <div className="plan-state" role="status">
      {plan.completedAt ? <span className="text-active">План закрыт</span>
        : !remaining ? <span>Все шаги учтены · план открыт</span>
        : <>
          {active > 0 && <span className="text-link">В работе · {active}</span>}
          {waiting > 0 && <span className="text-caution">Нужен ответ · {waiting}</span>}
          {blocked > 0 && <span className="text-danger">Заблокировано · {blocked}</span>}
          {!active && !waiting && !blocked && <span>В очереди · {remaining}</span>}
        </>}
      {skipped > 0 && <span>Пропущено · {skipped}</span>}
    </div>
    {expanded && <>
      {plan.summary && <p className="mt-2 whitespace-pre-wrap text-nav">{plan.summary}</p>}
      {progressGroups(plan.steps).map(group => <Steps key={group.steps[0].id} {...group} openChat={openChat} />)}
      {plan.updatedAt && <div className="mt-2"><Updated date={plan.updatedAt} /></div>}
    </>}
  </>
}

export function WorkspacePlan({ areaId, openChat }: { areaId: string; openChat: OpenChat }) {
  const { data, error, refresh } = useData<ProgressSnapshot>(workspacePath(areaId) + '/progress', 6000)
  if (!data?.progress && !error) return null
  return <section aria-label="Прогресс работы">
    {error && <div role="alert" className="flex items-center justify-between gap-2 text-xs text-caution">
      {data?.progress ? 'Не удалось обновить прогресс. Показаны последние данные.' : 'Не удалось загрузить прогресс.'}
      <IconButton title="Обновить прогресс" size="xs" onClick={refresh}><RefreshCw /></IconButton>
    </div>}
    {data?.progress && <Plan key={data.allocation} plan={data.progress} openChat={openChat} />}
  </section>
}
