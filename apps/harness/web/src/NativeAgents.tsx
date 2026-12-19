import { useState } from 'react'
import { Bot, ChevronRight, CircleHelp, RefreshCw } from 'lucide-react'
import { api } from './api'
import { AssistantText } from './AssistantText'
import { useAction, useData } from './data'
import type { History, Message } from './model'
import { Button, Loading, Retry, cn } from './ui'

export type AgentSummary = { id: string; name?: string; parent?: string; state: string }
type Detail = {
  prompt?: string; response?: string; truncated: boolean; messages: string[]
  tools: { name: string; state: string; durationMs?: number }[]
}
const labels: Record<string, string> = {
  queued: 'В очереди', running: 'Работает', waiting_for_input: 'Ждёт ответа',
  succeeded: 'Завершено', completed: 'Выполнено', failed: 'Ошибка', cancelled: 'Остановлен',
}

function AgentDetails({ path, active }: { path: string; active: boolean }) {
  const { data, error, refresh } = useData<Detail>(path, active ? 4000 : 0)
  if (error) return <Retry error={error} refresh={refresh} />
  if (!data) return <Loading />
  const messages = [...data.messages]
  if (data.response && messages.at(-1) !== data.response) messages.push(data.response)
  return <div className="space-y-2 border-l pl-3 text-ink">
    {data.prompt && <p className="whitespace-pre-wrap text-muted">{data.prompt}</p>}
    {data.tools.map((tool, i) => <div key={i} className="flex items-center gap-2 text-xs text-muted">
      <code className="min-w-0 flex-1 truncate">{tool.name}</code>
      <span>{labels[tool.state] ?? 'Неизвестно'}</span>
      {tool.durationMs != null && <span>{tool.durationMs} мс</span>}
    </div>)}
    {messages.map((text, i) => <AssistantText key={i} text={text} streaming={false} />)}
    {data.truncated && <p className="text-xs text-caution">Провайдер передал только часть данных.</p>}
    {!data.prompt && !messages.length && !data.tools.length &&
      <p className="text-muted">Провайдер передал только статус.</p>}
  </div>
}

export function NativeAgents({ message, chat, running }: { message: Message; chat: string; running: boolean }) {
  const [selected, select] = useState('')
  const agents = message.agents ?? []
  const path = ['chats', chat, 'runs', message.job!, 'agents'].map(encodeURIComponent).join('/')
  const names = new Map(agents.map((a, i) => [a.id, a.name || 'Субагент ' + (i + 1)]))
  return <details className="tool text-sm text-muted" onToggle={e => { if (!e.currentTarget.open) select('') }}>
    <summary className="flex cursor-pointer items-center gap-2">
      <Bot />Субагенты провайдера · {agents.length}<ChevronRight className="caret size-3" />
    </summary>
    {agents.map(agent => {
      const open = selected === agent.id
      const parent = agent.parent && names.get(agent.parent)
      const active = running && ['queued', 'running', 'waiting_for_input', 'unknown'].includes(agent.state)
      return <div key={agent.id} className="mt-1">
        <button className="flex w-full items-center gap-2 rounded-md py-1.5 text-left hover:text-ink"
          aria-expanded={open} onClick={() => select(open ? '' : agent.id)}>
          <ChevronRight className={cn('size-3', open && 'rotate-90')} />
          <span className="min-w-0 flex-1 truncate text-ink">{parent && parent + ' / '}{names.get(agent.id)}</span>
          <span className={cn('text-xs', active && 'text-active', agent.state === 'failed' && 'text-danger')}>
            {labels[agent.state] ?? 'Неизвестно'}
          </span>
        </button>
        {open && <AgentDetails key={agent.state} active={active} path={path + '/' + encodeURIComponent(agent.id)} />}
      </div>
    })}
  </details>
}

export function Recovery({ history, path, refresh }: { history: History; path: string; refresh: () => void }) {
  const { run, busy } = useAction()
  const { chat, recovery } = history
  if (!recovery) return chat.error && <p role="alert" className="text-sm text-danger">{chat.error}</p>
  return <section className="flex flex-wrap items-center gap-3 rounded-xl border bg-panel p-3 text-sm">
    <CircleHelp className="text-caution" />
    <div role="status" className="min-w-44 flex-1">
      <strong>{recovery.stopping ? 'Ждём подтверждения остановки' : 'Состояние запуска не подтверждено'}</strong>
      <p className="text-muted">{chat.error || 'Проверяем состояние у провайдера. Следующие сообщения останутся в очереди.'}</p>
    </div>
    <Button size="sm" variant="outline" disabled={busy} onClick={() => run(async () => {
      await api(path + '/runs/' + encodeURIComponent(recovery.job) + '/check', 'POST')
      refresh()
    })}><RefreshCw />Проверить состояние</Button>
  </section>
}
