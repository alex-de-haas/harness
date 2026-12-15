import { useState } from 'react'
import { ArrowLeft, Copy, CornerDownRight, MessagesSquare, Pin, PinOff, Reply, X } from 'lucide-react'
import { Dialog } from 'radix-ui'
import { toast } from 'sonner'
import { api, requestId } from './api'
import { useAction } from './data'
import { asSelection, choice, initialTarget, settingsOf } from './model'
import type { Catalog, Chat, History, Message, Selection } from './model'
import { TargetFields } from './Selection'
import { Button, IconButton, Modal, cn } from './ui'

type Navigate = (id: string, draft?: string) => void
export type Related = { id: string; title: string; kind: 'consult' | 'delegate'; parent: boolean }

export function RelatedChats({ history, select }: { history: History; select: Navigate }) {
  const links = history.links ?? []
  if (!links.length) return null
  const parent = links.find(link => link.parent)
  const children = links.filter(link => !link.parent)
  const item = (link: Related) => <button key={link.id} onClick={() => select(link.id)}
    className="flex max-w-full items-center gap-1.5 hover:underline" title={link.title}>
    {link.parent ? <ArrowLeft /> : <CornerDownRight />}
    <span className="truncate">{link.kind === 'consult' ? 'Консультация' : 'Делегирование'} · {link.title}</span>
  </button>
  return <div className="space-y-2 text-sm text-active">
    {parent && item(parent)}
    {children.length <= 2 ? children.map(item) : <details>
      <summary>Связанные чаты · {children.length}</summary>
      <div className="mt-2 max-h-48 space-y-2 overflow-auto">{children.map(item)}</div>
    </details>}
  </div>
}

export const messageAnchor = (id: string) => 'message-' + encodeURIComponent(id)

function PinAction({ message, chat, refresh }: { message: Message; chat: Chat; refresh: () => void }) {
  const { busy, run } = useAction()
  const pin = !message.pinned
  const label = message.role === 'assistant' ? 'ответ' : 'сообщение'
  return <IconButton title={(pin ? 'Закрепить ' : 'Открепить ') + label} size="xs" className={cn(!pin && 'text-active')}
    disabled={busy || message.preview} onClick={() => run(async () => {
      await api('chats/' + encodeURIComponent(chat.id) + '/pin', 'POST', { messageId: message.id, pinned: pin })
      refresh()
    })}>{pin ? <Pin /> : <PinOff />}</IconButton>
}

export function Pins({ history, refresh }: { history?: History; refresh: () => void }) {
  const [open, show] = useState(false)
  if (!history) return null
  const pins = history.messages.filter(message => message.pinned)
  const title = 'Закреплённые сообщения · ' + pins.length
  function jump(message: Message) {
    show(false)
    requestAnimationFrame(() => {
      const row = document.getElementById(messageAnchor(message.id))
      if (!row) return
      row.scrollIntoView({ block: 'center' })
      if (!matchMedia('(prefers-reduced-motion: reduce)').matches) {
        row.animate([{ backgroundColor: 'var(--color-selected)' }, { backgroundColor: 'transparent' }], 1500)
      }
    })
  }
  return <>
    <Button title={title} aria-label={title} variant="ghost" size="sm" className="px-1" onClick={() => show(true)}>
      <Pin />{pins.length || null}
    </Button>
    {open && <Dialog.Root open onOpenChange={show}>
      <Dialog.Portal>
        <Dialog.Overlay className="fixed inset-0 z-30 bg-slate-950/30" />
        <Dialog.Content className="fixed inset-y-0 right-0 z-40 flex w-96 max-w-[96vw] flex-col border-l bg-panel shadow-xl"
          aria-describedby={undefined}>
          <header className="flex items-center justify-between border-b bg-paper px-4 py-2.5">
            <Dialog.Title className="font-semibold">{title}</Dialog.Title>
            <IconButton title="Закрыть" onClick={() => show(false)}><X /></IconButton>
          </header>
          <div className="divide-y overflow-y-auto px-4">
            {!pins.length && <p className="my-4 text-muted">Закрепите сообщение значком булавки под ним.</p>}
            {pins.map(message => <div key={message.id} className="flex items-start gap-2 py-3">
              <button onClick={() => jump(message)} title="Перейти к сообщению"
                className="min-w-0 flex-1 text-left hover:text-active">
                <strong className="mb-1 block text-xs text-muted">{message.role === 'user' ? 'Вы' : 'Агент'}</strong>
                <span className="line-clamp-5 whitespace-pre-wrap wrap-anywhere">{message.text}</span>
              </button>
              <PinAction {...{ message, chat: history.chat, refresh }} />
            </div>)}
          </div>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>}
  </>
}

type MessageProps = { message: Message; chat: Chat; catalog: Catalog; select: Navigate; refresh: () => void }

export function MessageActions(props: MessageProps) {
  const { chat, message, refresh } = props
  const [editor, edit] = useState<{ source: Message; returning: boolean }>()
  const mine = message.role === 'user'
  const { run } = useAction()
  if (!mine && message.role !== 'assistant') return null
  const canQuote = !!message.text.trim() && message.text !== message.files?.map(f => '📎 ' + f.name).join('\n')
  return <div className={cn('mt-1 flex flex-wrap items-center gap-1', mine && 'justify-end')}>
    {!mine && <IconButton title="Копировать ответ" size="xs" onClick={() => run(async () => {
      await navigator.clipboard.writeText(message.text)
      toast.success('Ответ скопирован')
    })}><Copy /></IconButton>}
    <PinAction {...{ message, chat, refresh }} />
    {canQuote && <IconButton size="xs" disabled={message.preview} title={mine ? 'Обсудить сообщение' : 'Консультация'}
      onClick={() => edit({ source: message, returning: false })}><MessagesSquare /></IconButton>}
    {!mine && chat.parentId && <Button variant="ghost" size="sm"
      onClick={() => edit({ source: message, returning: true })}><Reply />Вернуть в черновик</Button>}
    {editor && <QuoteEditor {...props} message={editor.source} returning={editor.returning} close={() => edit(undefined)} />}
  </div>
}

function QuoteEditor({ message, chat, catalog, select, returning, close }: MessageProps & {
  returning: boolean; close: () => void
}) {
  const { busy, run } = useAction()
  const [origin] = useState(chat)
  const [target, setTarget] = useState<Selection>(() => {
    const manual = { ...choice(chat), profileId: null }
    return settingsOf(catalog, manual).valid ? manual : initialTarget(catalog.connections)
  })
  const [question, setQuestion] = useState('')
  const [quote, setQuote] = useState(message.text)
  const [id, reset] = useState(requestId)
  const update = (value: Selection) => { setTarget(value); reset(requestId()) }
  const exact = message.text === quote || message.text.replace(/\r\n?/g, '\n').includes(quote.replace(/\r\n?/g, '\n'))
  const valid = !!quote.trim() && (returning ? !!chat.parentId &&
    chat.parentId === origin.parentId : exact && !!question.trim() && settingsOf(catalog, target).valid)
  function submit() {
    if (!valid) return
    if (returning && chat.parentId) {
      select(chat.parentId, [quote, question.trim()].filter(Boolean).join('\n\n'))
      close()
      return
    }
    void run(async () => {
      const result = await api<{ id: string }>('chats/' + encodeURIComponent(chat.id) + '/consult', 'POST', {
        ...choice(target), requestId: id, messageId: message.id, workspaceId: origin.workspaceId ?? null,
        prompt: question.trim(), quote,
      })
      close()
      select(result.id)
    })
  }
  return <Modal title={returning ? 'Вернуть в черновик' : 'Консультация'} close={() => { if (!busy) close() }}>
    <form className="fields" onSubmit={event => { event.preventDefault(); submit() }}>
      {returning ? <p className="text-muted">Текст добавится в черновик исходного чата. Отправьте его после проверки.</p> :
        <>
          <label>Профиль
            <select value={target.profileId ?? ''} disabled={busy} onChange={event => {
              const profile = catalog.profiles.find(p => p.id === event.target.value)
              update(profile ? asSelection(profile) : { ...target, profileId: null })
            }}>
              <option value="">Без профиля</option>
              {catalog.profiles.map(p => <option key={p.id} value={p.id}>{p.name}</option>)}
            </select>
          </label>
          {target.profileId ? <div className="text-sm text-muted">{settingsOf(catalog, target).label}</div> :
            <fieldset disabled={busy} className="grid min-w-0 gap-3 sm:grid-cols-2">
              <TargetFields catalog={catalog} value={target} change={update} />
            </fieldset>}
          {!settingsOf(catalog, target).valid && <p className="text-caution">Выберите доступный профиль или модель.</p>}
          <p className="text-sm text-muted">
            {origin.workspaceId ? 'Оба агента видят общую рабочую область и могут менять файлы.' : 'Откроется отдельный чат.'}
            {' '}Из переписки передаётся только текст цитаты.
          </p>
        </>}
      <label>{returning ? 'Фрагмент ответа' : 'Сообщение или фрагмент'}
        <textarea rows={4} value={quote} disabled={busy}
          onChange={event => { setQuote(event.target.value); reset(requestId()) }} />
      </label>
      {!returning && !exact && <p className="text-caution">Оставьте точную цитату. Собственные замечания добавьте в вопрос.</p>}
      <label>{returning ? 'Ваш комментарий' : 'Ваш вопрос'}
        <textarea required={!returning} rows={3} value={question} disabled={busy}
          placeholder={returning ? 'Что стоит учесть при реализации?' : 'Например, какие риски есть у этого решения?'}
          onChange={event => { setQuestion(event.target.value); reset(requestId()) }} />
      </label>
      <div className="flex flex-wrap justify-end gap-2">
        <Button variant="outline" disabled={busy} onClick={close}>Отмена</Button>
        <Button type="submit" disabled={busy || !valid}>{returning ? 'В черновик' : 'Спросить в новом чате'}</Button>
      </div>
    </form>
  </Modal>
}
