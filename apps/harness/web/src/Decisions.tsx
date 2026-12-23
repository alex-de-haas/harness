import { ArrowUpRight, CircleAlert, CircleCheck, MessageCircleQuestion, ShieldCheck, X } from 'lucide-react'
import { createContext, useContext, useEffect, useId, useRef, useState } from 'react'
import { ReplyBody } from './MessageText'
import { Dictation } from './Voice'
import { api, requestId } from './api'
import { requestMark, useAction, useData } from './data'
import type { Chat, Decision, History, Question } from './model'
import type { Workspace } from './workspaces'
import { Checkbox, Input, RadioGroup, RadioGroupItem } from './controls'
import { Badge, Button, IconButton, Loading, Retry, cn } from './ui'

// The inbox and chat can show the same request before, during and after a
// POST. Keep the form and idempotency key scoped to this signed-in user.
type Attempt = { state: 'submitted' | 'dismissed'; confirmed: number }
  | { state: 'dismissing' }
  | { state: 'sending' | 'pending' | 'failed'; id: string; payload: string }

export function useAnswers(history?: History, started = 0) {
  const [drafts] = useState(() => new Map<string, FormData>())
  const [attempts, setAttempts] = useState<Record<string, Attempt>>({})
  // Discard confirmations for requests no longer present in this chat.
  useEffect(() => {
    if (!history || !Object.keys(attempts).length) return
    const prefix = 'chats/' + encodeURIComponent(history.chat.id) + ':'
    const open = new Set(history.pending?.map(item => prefix + decisionKey(item)))
    const closed = Object.keys(attempts).filter(key => {
      const item = attempts[key]
      return key.startsWith(prefix) && 'confirmed' in item && started > item.confirmed && !open.has(key)
    })
    if (!closed.length) return
    setAttempts(previous => {
      const kept = { ...previous }
      for (const key of closed) delete kept[key]
      return kept
    })
  }, [history, started, attempts])
  return { drafts, attempts, setAttempts, started }
}

export const DraftAnswers = createContext<ReturnType<typeof useAnswers> | null>(null)
export const decisionKey = (d: Decision) => JSON.stringify([d.runId, d.generation, d.id, d.revision])

function answer(question: Question, data: FormData) {
  const values = data.getAll('option:' + question.id).map(String)
  const text = String(data.get('text:' + question.id) ?? '').trim()
  if (text) values.push(text)
  if (!values.length && question.required === false) return undefined
  if (values.length === 0 || (!question.multiple && values.length !== 1)) return null
  return question.multiple ? values : values[0]
}

function QuestionFields({ question, draft, busy, recording, setRecording }: {
  question: Question; draft?: FormData; busy: boolean
  recording: string | null; setRecording: (id: string | null) => void
}) {
  const field = useRef<HTMLInputElement>(null)
  const promptId = useId()
  const answerId = useId()
  const active = recording === question.id
  const name = 'option:' + question.id
  const textName = 'text:' + question.id
  const [selected, select] = useState(String(draft?.get(name) ?? ''))
  const [text, edit] = useState(String(draft?.get(textName) ?? ''))
  const options = question.options?.map(option => <label key={option.id}
    className="flex cursor-pointer items-center gap-2 rounded-lg border px-3 py-2 hover:bg-soft has-aria-checked:border-active has-aria-checked:bg-selected">
    {question.multiple
      ? <Checkbox name={name} value={option.id} defaultChecked={draft?.getAll(name).includes(option.id)} />
      : <RadioGroupItem value={option.id} />}
    <span>{option.label}{option.description && <small className="block text-muted">{option.description}</small>}</span>
  </label>)
  return <fieldset disabled={busy} aria-labelledby={promptId} className="min-w-0 space-y-2">
    <div id={promptId} className="mb-1 font-medium"><ReplyBody text={question.text} /></div>
    {question.multiple || !options?.length ? options :
      <RadioGroup name={name} aria-labelledby={promptId} value={selected} onValueChange={id => { select(id); edit('') }}>
        {options}
      </RadioGroup>}
    {(question.allowText || !options?.length) &&
      <div className="relative">
        <span id={answerId} hidden>Ответ ·</span>
        <Input ref={field} value={text} name={textName} aria-labelledby={answerId + ' ' + promptId} placeholder="Свой ответ"
          className={active ? 'pr-28' : 'pr-10'}
          onChange={event => {
            edit(event.target.value)
            if (!question.multiple && event.target.value) select('')
          }} />
        <div className="absolute inset-y-0 right-1 flex items-center">
          <Dictation target={field} disabled={busy || recording !== null}
            active={on => setRecording(on ? question.id : null)}
            insert={(phrase, start, end) => {
              const input = field.current!
              input.setRangeText(phrase, start, end, 'end')
              // Follow the same selection and draft updates as keyboard input.
              input.dispatchEvent(new Event('input', { bubbles: true }))
              input.focus()
            }} />
        </div>
      </div>}
  </fieldset>
}

export function Respond({ path, decision, refresh, inbox = false, inboxStarted }: {
  path: string; decision: Decision; refresh: () => void; inbox?: boolean; inboxStarted?: number
}) {
  const local = useAnswers()
  const { drafts, attempts, setAttempts, started } = useContext(DraftAnswers) ?? local
  const key = path + ':' + decisionKey(decision)
  const draft = drafts.get(key)
  const next = decision.delivery === 'next_turn'
  const optional = decision.kind === 'question' &&
    (next || (decision.delivery === 'continue_run' && decision.isBlocking === false))
  // A queued answer can fail or be cancelled before the very next poll.
  // Only a GET started after confirmation can reopen the same revision.
  const prior = attempts[key]
  const snapshot = inbox ? inboxStarted ?? 0 : started
  const attempt = next && prior?.state === 'submitted' && snapshot > prior.confirmed ? undefined : prior
  const [warning, setWarning] = useState('')
  const [recording, setRecording] = useState<string | null>(null)
  const action = useAction()
  const busy = action.busy || attempt?.state === 'sending' || attempt?.state === 'dismissing'
  if (attempt?.state === 'dismissed') return inbox ? <p role="status">Вопрос закрыт без ответа</p> : null
  if (!decision.runId || !decision.generation) {
    return <p role="alert" className="text-sm text-caution">Не удалось определить запуск для ответа. Обновите чат.</p>
  }
  const reference = {
    runId: decision.runId, generation: decision.generation,
    decisionId: decision.id, decisionRevision: decision.revision,
  }
  const record = (value?: Attempt) => setAttempts(previous => {
    const updated = { ...previous }
    if (value) updated[key] = value
    else delete updated[key]
    return updated
  })
  const canDismiss = optional && attempt?.state !== 'submitted'
  const dismiss = () => action.run(async () => {
    if (busy || !canDismiss) return
    record({ state: 'dismissing' })
    try {
      const result = await api<{ ok: boolean }>(path + '/dismiss', 'POST', reference)
      if (result?.ok !== true) throw new Error('Harness не подтвердил закрытие вопроса.')
      drafts.delete(key)
      record({ state: 'dismissed', confirmed: requestMark() })
    } catch (error) {
      // A failed dismissal must preserve the draft and any previous answer's retry key.
      record(attempt)
      throw error
    } finally { refresh() }
  })
  const send = (response: unknown) => action.run(async () => {
    if (busy || attempt?.state === 'submitted') return
    const payload = JSON.stringify(response)
    const id = attempt && 'payload' in attempt && attempt.payload === payload ? attempt.id : requestId()
    record({ state: 'sending', id, payload })
    try {
      const result = await api<{ state?: string }>(path + '/respond', 'POST', {
        ...reference, requestId: id, response,
      })
      if (result?.state === 'pending') {
        record({ state: 'pending', id, payload })
        return
      }
      if (next && result?.state !== 'queued' && result?.state !== 'applied')
        throw new Error('Harness не подтвердил приём ответа.')
      drafts.delete(key)
      record({ state: 'submitted', confirmed: requestMark() })
    } catch (error) {
      record({ state: 'failed', id, payload })
      throw error
    } finally { refresh() }
  })
  return <section className={cn('space-y-3 text-sm', !inbox && 'rounded-xl border border-caution/30 bg-caution/5 p-4')}>
    <div className="flex items-center justify-between gap-2">
      <h3 className="flex items-center gap-2 font-semibold">
        {!inbox && <CircleAlert className="text-caution" />}{decision.title || decision.toolName || (optional ? 'Вопрос агента' : 'Агент ждёт ответа')}
      </h3>
      {canDismiss && <IconButton title="Закрыть вопрос без ответа" size="xs" className="-my-1 -mr-1"
        disabled={busy} onClick={dismiss}><X /></IconButton>}
    </div>
    {next && attempt?.state !== 'submitted' && <p className="text-muted">
      Агент может продолжать работу. Он получит ответ на следующем ходу в этом же чате.
    </p>}
    {optional && !next && attempt?.state !== 'submitted' && <p className="text-muted">
      Агент продолжает работу. Ответ отправится сразу.
    </p>}
    {decision.kind === 'approval' && decision.input != null && <details>
      <summary>Параметры запроса {decision.toolName}</summary>
      <pre className="mt-2 max-h-60 overflow-auto rounded-lg border bg-paper p-3 text-xs whitespace-pre-wrap">
        {JSON.stringify(decision.input, null, 2)}
      </pre>
    </details>}
    {attempt?.state === 'pending' && <p role="status" className="text-caution">
      Передача ответа пока не подтверждена. Можно повторить отправку.
    </p>}
    {attempt?.state === 'submitted' ? <p role="status" className="flex items-center gap-2 text-active">
      <CircleCheck />{next ? 'Ответ принят для следующего хода в этом чате' : 'Ответ передан провайдеру'}
    </p> : decision.kind === 'approval' ? <div className="flex gap-2">
      <Button size="sm" disabled={busy} onClick={() => send({ kind: 'approval', decision: 'allow' })}>Разрешить</Button>
      <Button size="sm" variant="outline" disabled={busy} onClick={() => send({ kind: 'approval', decision: 'deny' })}>Отклонить</Button>
    </div> : <form className="space-y-3" onChange={event => {
      drafts.set(key, new FormData(event.currentTarget))
    }} onSubmit={event => {
      event.preventDefault()
      if (recording !== null) return
      const data = new FormData(event.currentTarget)
      const entries = decision.questions?.map(q => [q.id, answer(q, data)]) ?? []
      if (!entries.length || entries.some(([, value]) => value === null)) {
        setWarning('Ответьте на каждый вопрос. Для одиночного выбора укажите один вариант или свой ответ.')
        return
      }
      setWarning('')
      void send({ kind: 'question', answers: Object.fromEntries(entries) })
    }}>
      {decision.questions?.map(question =>
        <QuestionFields key={question.id} question={question} draft={draft} busy={busy}
          recording={recording} setRecording={setRecording} />)}
      {warning && <p role="alert" className="text-caution">{warning}</p>}
      <Button size="sm" type="submit" disabled={busy || recording !== null}>Ответить</Button>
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
        Открытые запросы <Badge className="border-line">{items.length}</Badge>
      </h2>}
      {items?.map(({ chatId, decision, interrupted }) => {
        const chat = chats?.find(c => c.id === chatId)
        const area = areas.find(a => a.id === chat?.workspaceId)
        const approval = decision?.kind === 'approval'
        const Icon = interrupted ? CircleAlert : approval ? ShieldCheck : MessageCircleQuestion
        return <article key={decision ? chatId + ':' + decisionKey(decision) : chatId}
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
          {decision && <Respond decision={decision} inbox inboxStarted={inbox.started} path={'chats/' + encodeURIComponent(chatId)}
            refresh={() => { inbox.refresh(); refresh() }} />}
          {interrupted && <p>Состояние запуска не подтверждено. Проверьте его в чате перед ответом.</p>}
        </article>
      })}
    </div>
  </section>
}
