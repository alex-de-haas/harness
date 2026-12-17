import { useEffect, useRef, useState } from 'react'
import { Check, MessageSquareText, Pencil, Plus, RotateCw, Trash2 } from 'lucide-react'
import { toast } from 'sonner'
import { api } from './api'
import { requestMark, useAction, useData } from './data'
import { Input, Select, Textarea } from './controls'
import { Badge, Button, IconButton, Loading, Modal, Retry } from './ui'

export type Prompt = { name: string; text: string }
type VoiceKind = 'speech-to-text' | 'text-to-speech'
type Voice = Record<VoiceKind, {
  chosen: string | null; unavailable: boolean
  options: { id: string; name: string; available: boolean }[]
}>
const voices = { 'speech-to-text': 'Диктовка', 'text-to-speech': 'Озвучивание ответов' } as const

export function InputSettings({ section }: { section: 'voice' | 'prompts' }) {
  return section === 'voice' ? <VoiceForm /> : <PromptForm />
}

function VoiceForm() {
  const { data, error, refresh } = useData<Voice>('inputs/voice')
  const [values, edit] = useState<Partial<Record<VoiceKind, string | null>>>({})
  const { busy, run } = useAction()
  if (error) return <Retry error={error} refresh={refresh} />
  if (!data) return <Loading />
  return <form className="fields" onSubmit={event => {
    event.preventDefault()
    void run(async () => {
      await api('inputs/voice', 'PUT', values)
      toast.success('Настройки голоса сохранены')
      refresh()
    })
  }}>
    <div className="pref-heading">
      <h2>Голос</h2>
      <IconButton title="Обновить список" onClick={refresh} disabled={busy}><RotateCw /></IconButton>
      <Button type="submit" disabled={busy || !Object.keys(values).length}><Check />Сохранить</Button>
    </div>
    <p className="text-muted">Выбранные подключения для диктовки и озвучивания ответов используются во всех чатах. Запись начинается только при нажатии на микрофон.</p>
    {(Object.keys(voices) as VoiceKind[]).map(kind => {
      const row = data[kind]
      const value = kind in values ? values[kind] : row.chosen
      return <label key={kind}>{voices[kind]}
        <Select value={value ?? ''} disabled={busy} onValueChange={id => edit({ ...values, [kind]: id || null })}
          options={[
            { value: '', label: 'Не выбрано' },
            ...(value && !row.options.some(o => o.id === value)
              ? [{ value, label: 'Подключение недоступно', disabled: true }] : []),
            ...row.options.map(o => ({ value: o.id, label: o.name + (o.available ? '' : ' · Недоступно'), disabled: !o.available })),
          ]} />
        {(row.unavailable || !row.options.length) && <span className="text-xs font-normal text-muted">
          {row.unavailable ? 'Список недоступен. Проверьте права Harness в ядре.' : 'Настройте подключение в приложении провайдера.'}
        </span>}
      </label>
    })}
  </form>
}

type PromptAction = { type: 'add'; prompt?: never } | { type: 'edit' | 'delete'; prompt: Prompt }

function shortcut(name: string) {
  return '!' + name.trim().replace(/^!+/, '')
}

function PromptForm() {
  const { data, started, error, refresh } = useData<{ prompts: Prompt[] }>('inputs/prompts')
  const [action, setAction] = useState<PromptAction>()
  const addButton = useRef<HTMLButtonElement>(null)
  const trigger = useRef<HTMLButtonElement>(null)
  const [saved, setSaved] = useState<{ prompts: Prompt[]; mark: number }>()
  function open(button: HTMLButtonElement, next: PromptAction) {
    trigger.current = button
    setAction(next)
  }
  useEffect(() => {
    if (action || !trigger.current) return
    const button = trigger.current.isConnected ? trigger.current : addButton.current
    button?.focus()
    trigger.current = null
  }, [action])
  // The next edit can start before the list reloads after a successful PUT.
  const items = saved && saved.mark > (started ?? 0) ? saved.prompts : data?.prompts
  if (!items) return error ? <Retry error={error} refresh={refresh} /> : <Loading />
  return <div className="prompt-settings space-y-4">
    <div className="pref-heading">
      <h2>Промпты</h2>
      <Button ref={addButton} disabled={items.length >= 100} onClick={e => open(e.currentTarget, { type: 'add' })}>
        <Plus />Добавить промпт
      </Button>
    </div>
    <p className="text-muted">Введите <kbd className="rounded border bg-panel px-1.5">!</kbd> в чате и выберите промпт. Текст можно изменить перед отправкой.</p>
    {error && <Retry error={error} refresh={refresh} />}
    {items.length ? <ul className="space-y-2">
      {items.map(prompt => {
        const label = shortcut(prompt.name)
        return <li key={prompt.name} className="flex items-center rounded-lg border pr-2 transition-colors hover:bg-panel">
          <Button variant="ghost" aria-label={'Редактировать ' + label}
            onClick={e => open(e.currentTarget, { type: 'edit', prompt })}
            className="group h-auto min-w-0 flex-1 justify-start py-3 pr-2 text-left font-normal hover:bg-transparent">
            <span className="prompt-summary">
              <Badge variant="success" className="h-6 max-w-[40%] bg-selected px-2 font-mono text-[13px] font-semibold">
                <span className="truncate" title={label}>{label}</span>
              </Badge>
              <span className="truncate">{prompt.text}</span>
            </span>
            <Pencil className="group-hover:text-active" />
          </Button>
          <IconButton title={'Удалить ' + label} className="hover:bg-danger/10 hover:text-danger"
            onClick={e => open(e.currentTarget, { type: 'delete', prompt })}><Trash2 /></IconButton>
        </li>
      })}
    </ul> : <div className="flex flex-col items-center gap-2 rounded-lg border border-dashed p-6 text-center text-muted">
      <MessageSquareText className="size-6" />
      <p>Пока нет промптов</p>
    </div>}
    {action && <PromptDialog action={action} items={items} close={() => setAction(undefined)} done={prompts => {
      setSaved({ prompts, mark: requestMark() })
      setAction(undefined)
      refresh()
    }} />}
  </div>
}

function PromptDialog({ action, items, close, done }: {
  action: PromptAction; items: Prompt[]; close: () => void; done: (prompts: Prompt[]) => void
}) {
  const { busy, run } = useAction()
  const original = action.prompt
  const removing = action.type === 'delete'
  const [draft, edit] = useState<Prompt>(original ?? { name: '', text: '' })
  const name = draft.name.trim()
  const label = shortcut(name)
  const duplicate = name !== original?.name && items.some(p =>
    p.name !== original?.name && shortcut(p.name).toLowerCase() === label.toLowerCase())
  const unchanged = name === original?.name && draft.text === original.text
  const current = items.find(p => p.name === original?.name)
  const conflict = original ? current?.text !== original.text : items.length >= 100
  const disabled = busy || conflict || (!removing && (unchanged || duplicate || label === '!' || !draft.text.trim()))
  return <Modal title={removing ? 'Удалить промпт?' : original ? 'Редактировать промпт' : 'Новый промпт'}
    close={() => { if (!busy) close() }}>
    <form className="fields" onSubmit={event => {
      event.preventDefault()
      if (disabled) return
      void run(async () => {
        const prompt = { name, text: draft.text }
        const prompts = removing ? items.filter(p => p !== current)
          : original ? items.map(p => p === current ? prompt : p) : [...items, prompt]
        await api('inputs/prompts', 'PUT', { prompts })
        toast.success(removing ? 'Промпт удалён' : 'Промпт сохранён')
        done(prompts)
      })
    }}>
      {removing ? <p className="wrap-anywhere">Промпт <strong>{label}</strong> будет удалён. Отменить удаление нельзя.</p> : <>
        <label>Название промпта
          <Input autoFocus required maxLength={80} placeholder="Например, Ревью" value={draft.name} disabled={busy}
            aria-invalid={duplicate} onChange={e => edit({ ...draft, name: e.target.value })} />
        </label>
        {duplicate && <p role="alert" className="-mt-2 text-sm text-danger">Промпт с таким названием уже есть.</p>}
        <label>Текст промпта
          <Textarea rows={7} required maxLength={16000} placeholder="Что нужно сделать?" value={draft.text}
            disabled={busy} onChange={e => edit({ ...draft, text: e.target.value })} />
        </label>
      </>}
      {conflict && <p role="alert" className="text-danger">Список промптов изменился. Откройте его заново.</p>}
      <div className="flex flex-wrap justify-end gap-2">
        <Button variant="outline" onClick={close} disabled={busy}>Отмена</Button>
        <Button type="submit" variant={removing ? 'destructive' : 'primary'} disabled={disabled}>
          {removing ? <><Trash2 />Удалить</> : <><Check />Сохранить</>}
        </Button>
      </div>
    </form>
  </Modal>
}
