import { useState } from 'react'
import { Check, Plus, Trash2 } from 'lucide-react'
import { toast } from 'sonner'
import { api } from './api'
import { useAction, useData } from './data'
import { Button, IconButton, Loading, Retry } from './ui'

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
    <p className="text-sm text-muted">Выберите подключения, которым можно отправлять запись микрофона и текст ответа. Запись начинается только при нажатии на микрофон.</p>
    {(Object.keys(voices) as VoiceKind[]).map(kind => {
      const row = data[kind]
      const value = kind in values ? values[kind] : row.chosen
      return <label key={kind}>{voices[kind]}
        <select value={value || ''} disabled={busy} onChange={event => edit({ ...values, [kind]: event.target.value || null })}>
          <option value="">Не выбрано</option>
          {value && !row.options.some(o => o.id === value) && <option disabled value={value}>Подключение недоступно</option>}
          {row.options.map(o => <option key={o.id} value={o.id} disabled={!o.available}>{o.name}{!o.available && ' · Недоступно'}</option>)}
        </select>
        {(row.unavailable || !row.options.length) && <span className="text-xs font-normal text-muted">
          {row.unavailable ? 'Список недоступен. Проверьте права Harness в ядре.' : 'Настройте подключение в приложении провайдера.'}
        </span>}
      </label>
    })}
    <div className="flex items-center justify-between gap-2">
      <Button variant="ghost" onClick={refresh} disabled={busy}>Обновить список</Button>
      <Button type="submit" disabled={busy || !Object.keys(values).length}><Check />Сохранить</Button>
    </div>
  </form>
}

function PromptForm() {
  const { data, error, refresh } = useData<{ prompts: Prompt[] }>('inputs/prompts')
  const [changes, edit] = useState<Prompt[]>()
  const { busy, run } = useAction()
  if (error) return <Retry error={error} refresh={refresh} />
  if (!data) return <Loading />
  const items = changes ?? data.prompts
  const change = (index: number, patch: Partial<Prompt>) => edit(items.map((p, i) => i === index ? { ...p, ...patch } : p))
  const names = items.map(p => p.name.trim().toLowerCase())
  const duplicate = new Set(names).size !== names.length
  return <form className="fields" onSubmit={event => {
    event.preventDefault()
    void run(async () => {
      const prompts = items.map(p => ({ name: p.name.trim(), text: p.text }))
      await api('inputs/prompts', 'PUT', { prompts })
      toast.success('Промпты сохранены')
      edit(prompts)
      refresh()
    })
  }}>
    <p className="text-sm text-muted">Введите <kbd>!</kbd> в чате и выберите промпт. Перед отправкой его можно отредактировать.</p>
    {items.map((item, index) => <fieldset disabled={busy} key={index} className="min-w-0 space-y-2 border-b pb-3">
      <div className="flex items-center gap-2">
        <input aria-label="Название промпта" placeholder="Например, Ревью" value={item.name} required maxLength={80}
          onChange={e => change(index, { name: e.target.value })} />
        <IconButton title="Удалить промпт" onClick={() => edit(items.filter((_, i) => i !== index))}><Trash2 /></IconButton>
      </div>
      <textarea aria-label="Текст промпта" rows={3} placeholder="Текст промпта…" required value={item.text} maxLength={16000}
        onChange={e => change(index, { text: e.target.value })} />
    </fieldset>)}
    {duplicate && <p className="text-sm text-danger">Названия промптов должны различаться.</p>}
    <div className="flex flex-wrap items-center justify-between gap-1">
      <Button variant="ghost" disabled={busy || items.length >= 100} onClick={() => edit([...items, { name: '', text: '' }])}><Plus />Добавить промпт</Button>
      <Button type="submit" disabled={busy || !changes || duplicate || items.some(p => !p.name.trim() || !p.text.trim())}><Check />Сохранить</Button>
    </div>
  </form>
}
