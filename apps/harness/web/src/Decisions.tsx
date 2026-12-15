import { CircleAlert } from 'lucide-react'
import { useState } from 'react'
import { api, requestId } from './api'
import { useAction } from './data'
import type { Decision, Question } from './model'
import { Button } from './ui'

function answer(question: Question, data: FormData) {
  const values = data.getAll('option:' + question.id).map(String)
  const text = String(data.get('text:' + question.id) ?? '').trim()
  if (text) values.push(text)
  if (!values.length && question.required === false) return undefined
  if (values.length === 0 || (!question.multiple && values.length !== 1)) return null
  return question.multiple ? values : values[0]
}

export function Respond({ path, decision, refresh }: { path: string; decision: Decision; refresh: () => void }) {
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
    refresh()
  })
  return <section className="space-y-3 rounded-xl border border-caution/30 bg-caution/5 p-4 text-sm">
    <h3 className="flex items-center gap-2 font-semibold">
      <CircleAlert className="text-caution" />{decision.title || decision.toolName || 'Агент ждёт ответа'}
    </h3>
    {decision.kind === 'approval' && decision.input != null && <details>
      <summary>Параметры запроса {decision.toolName}</summary>
      <pre className="mt-2 max-h-60 overflow-auto rounded-lg border bg-paper p-3 text-xs whitespace-pre-wrap">
        {JSON.stringify(decision.input, null, 2)}
      </pre>
    </details>}
    {decision.delivery === 'next_turn' ? <p role="alert" className="text-caution">
      Провайдер ждёт ответ в следующем запуске. Эта версия Harness поддерживает ответы только в текущем запуске.
    </p> : decision.kind === 'approval' ? <div className="flex gap-2">
      <Button size="sm" disabled={busy} onClick={() => send({ kind: 'approval', decision: 'allow' })}>Разрешить</Button>
      <Button size="sm" variant="outline" disabled={busy} onClick={() => send({ kind: 'approval', decision: 'deny' })}>Отклонить</Button>
    </div> : <form className="space-y-3" onSubmit={event => {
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
        {question.options?.map(option => <label key={option.id} className="flex items-center gap-2">
          <input type={question.multiple ? 'checkbox' : 'radio'} value={option.id} name={'option:' + question.id}
            onChange={event => {
              const free = event.currentTarget.closest('fieldset')?.querySelector<HTMLInputElement>('input[type=text]')
              if (!question.multiple && free) free.value = ''
            }} />
          <span>{option.label}{option.description && <small className="block text-muted">{option.description}</small>}</span>
        </label>)}
        {(question.allowText || !question.options?.length) &&
          <input type="text" name={'text:' + question.id} aria-label={'Ответ · ' + question.text} placeholder="Свой ответ"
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
