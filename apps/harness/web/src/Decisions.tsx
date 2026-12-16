import { ArrowUpRight, CircleAlert, CircleCheck, MessageCircleQuestion, ShieldCheck } from 'lucide-react'
import { createContext, useContext, useState } from 'react'
import { api, requestId } from './api'
import { useAction, useData } from './data'
import type { Chat, Decision, Question } from './model'
import type { Workspace } from './workspaces'
import { Badge, Button, Loading, Retry, cn } from './ui'

// A reply draft belongs to this user and exact provider request. Keep it
// in memory when switching between the inbox and the chat.
export const DraftAnswers = createContext<Map<string, FormData> | null>(null)
export const decisionKey = (d: Decision) => JSON.stringify([d.runId, d.generation, d.id, d.revision])

function answer(question: Question, data: FormData) {
  const values = data.getAll('option:' + question.id).map(String)
  const text = String(data.get('text:' + question.id) ?? '').trim()
  if (text) values.push(text)
  if (!values.length && question.required === false) return undefined
  if (values.length === 0 || (!question.multiple && values.length !== 1)) return null
  return question.multiple ? values : values[0]
}

export function Respond({ path, decision, refresh, inbox = false }: {
  path: string; decision: Decision; refresh: () => void; inbox?: boolean
}) {
  const drafts = useContext(DraftAnswers)
  const key = decisionKey(decision)
  const draft = drafts?.get(key)
  const [submitted, confirm] = useState(false)
  const [warning, setWarning] = useState('')
  const { busy, run } = useAction()
  if (!decision.runId || !decision.generation) {
    return <p role="alert" className="text-sm text-caution">Не удалось определить запуск для ответа. Обновите чат.</p>
  }
  const send = (response: unknown) => run(async () => {
    await api(path + '/respond', 'POST', {
      runId: decision.runId, generation: decision.generation,
      decisionId: decision.id, decisionRevision: decision.revision, requestId: requestId(), response,
    })
    drafts?.delete(key)
    confirm(true)
    refresh()
  })
  return <section className={cn('space-y-3 text-sm', !inbox && 'rounded-xl border border-caution/30 bg-caution/5 p-4')}>
    <h3 className="flex items-center gap-2 font-semibold">
      {!inbox && <CircleAlert className="text-caution" />}{decision.title || decision.toolName || 'Агент ждёт ответа'}
    </h3>
    {decision.kind === 'approval' && decision.input != null && <details>
      <summary>Параметры запроса {decision.toolName}</summary>
      <pre className="mt-2 max-h-60 overflow-auto rounded-lg border bg-paper p-3 text-xs whitespace-pre-wrap">
        {JSON.stringify(decision.input, null, 2)}
      </pre>
    </details>}
    {submitted ? <p role="status" className="flex items-center gap-2 text-active"><CircleCheck />Ответ передан провайдеру</p> :
    decision.delivery === 'next_turn' ? <p role="alert" className="text-caution">
      Провайдер ждёт ответ в следующем запуске. Эта версия Harness поддерживает ответы только в текущем запуске.
    </p> : decision.kind === 'approval' ? <div className="flex gap-2">
      <Button size="sm" disabled={busy} onClick={() => send({ kind: 'approval', decision: 'allow' })}>Разрешить</Button>
      <Button size="sm" variant="outline" disabled={busy} onClick={() => send({ kind: 'approval', decision: 'deny' })}>Отклонить</Button>
    </div> : <form className="space-y-3" onChange={event => {
      drafts?.set(key, new FormData(event.currentTarget))
    }} onSubmit={event => {
      event.preventDefault()
      const data = new FormData(event.currentTarget)
      const entries = decision.questions?.map(q => [q.id, answer(q, data)]) ?? []
      if (!entries.length || entries.some(([, value]) => value === null)) {
        setWarning('Ответьте на каждый вопрос. Для одиночного выбора укажите один вариант или свой ответ.')
        return
      }
      setWarning('')
      void send({ kind: 'question', answers: Object.fromEntries(entries) })
    }}>
      {decision.questions?.map(question => <fieldset key={question.id} className="space-y-2">
        <legend className="mb-1 font-medium">{question.text}</legend>
        {question.options?.map(option => <label key={option.id} className="flex cursor-pointer items-center gap-2 rounded-lg border px-3 py-2 hover:bg-soft has-checked:border-active has-checked:bg-selected">
          <input defaultChecked={draft?.getAll('option:' + question.id).includes(option.id)} type={question.multiple ? 'checkbox' : 'radio'} value={option.id} name={'option:' + question.id}
            onChange={event => {
              const free = event.currentTarget.closest('fieldset')?.querySelector<HTMLInputElement>('input[type=text]')
              if (!question.multiple && free) free.value = ''
            }} />
          <span>{option.label}{option.description && <small className="block text-muted">{option.description}</small>}</span>
        </label>)}
        {(question.allowText || !question.options?.length) &&
          <input defaultValue={String(draft?.get('text:' + question.id) ?? '')} type="text" name={'text:' + question.id} aria-label={'Ответ · ' + question.text} placeholder="Свой ответ"
            onChange={event => {
              if (question.multiple || !event.target.value) return
              event.currentTarget.closest('fieldset')?.querySelectorAll('input[type=radio]').forEach(node => {
                if (node instanceof HTMLInputElement) node.checked = false
              })
            }} />}
      </fieldset>)}
      {warning && <p role="alert" className="text-caution">{warning}</p>}
      <Button size="sm" type="submit" disabled={busy}>Ответить</Button>
    </form>}
  </section>
}

type RequestItem = { chatId: string; interrupted?: boolean; decision?: Decision }

export function Attention({ chats, areas, select, refresh }: {
  chats?: Chat[]; areas: Workspace[]; select: (id: string) => void; refresh: () => void
}) {
  const inbox = useData<{ items: RequestItem[] }>('attention', 5000)
  const items = inbox.data?.items
  return <section className="min-h-0 flex-1 overflow-y-auto bg-panel px-4 py-6 sm:px-7" aria-label="Запросы агентов">
    <div className="mx-auto max-w-[920px] space-y-3 wrap-anywhere">
      {inbox.error && <Retry error={inbox.error} refresh={inbox.refresh} />}
      {!items && !inbox.error && <Loading />}
      {items?.length === 0 && !inbox.error && <div role="status" className="flex items-center gap-2 rounded-xl border bg-card p-5">
        <CircleCheck className="size-[18px] text-active" />Все запросы обработаны
      </div>}
      {!!items?.length && <h2 className="flex items-center gap-2 text-base font-semibold">
        Ожидают действий <Badge className="border-line">{items.length}</Badge>
      </h2>}
      {items?.map(({ chatId, decision, interrupted }) => {
        const chat = chats?.find(c => c.id === chatId)
        const area = areas.find(a => a.id === chat?.workspaceId)
        const approval = decision?.kind === 'approval'
        const Icon = interrupted ? CircleAlert : approval ? ShieldCheck : MessageCircleQuestion
        return <article key={decision ? decisionKey(decision) : chatId}
          className="space-y-3 rounded-xl border bg-card p-4 sm:p-5">
          <div className="flex flex-wrap items-center justify-between gap-2 text-[13px]">
            <span className={cn('flex items-center gap-2 font-medium', approval || interrupted ? 'text-caution' : 'text-link')}>
              <Icon />{interrupted ? 'Требуется проверка' : approval ? 'Запрос разрешения' : 'Вопрос агента'}
            </span>
            <button type="button" className="flex min-w-0 items-center gap-1.5 text-muted hover:text-link"
              onClick={() => select(chatId)}>
              <span className="truncate">{area && area.title + ' / '}{chat?.title || 'Открыть чат'}</span><ArrowUpRight />
            </button>
          </div>
          {decision && <Respond decision={decision} inbox path={'chats/' + encodeURIComponent(chatId)}
            refresh={() => { inbox.refresh(); refresh() }} />}
          {interrupted && <p>Связь прервалась. Проверьте состояние запуска в чате перед ответом.</p>}
        </article>
      })}
    </div>
  </section>
}
