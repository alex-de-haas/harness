import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { KeyboardEvent, RefObject } from 'react'
import { ArrowLeft, Blocks, Check, FileText, LoaderCircle, Paperclip, Plus, Search, Settings2, X } from 'lucide-react'
import { Popover } from 'radix-ui'
import { toast } from 'sonner'
import { useData } from './data'
import { api } from './api'
import { Input } from './controls'
import { AppIcon, Button, IconButton, Retry, cn } from './ui'
import type { Prompt } from './InputSettings'

export type Attachment = { id: string; name: string; sizeBytes: number; mediaType: string }
type App = { id: string; displayName?: string }
type Item = { title: string; info: string; insert: string; app?: string }
type Trigger = { mode: '@' | '!'; start: number; end: number; query: string; search?: boolean }

export function trigger(value: string, end: number): Trigger | undefined {
  const match = /(?:^|\s)([@!])([^\s@!]{0,128})$/u.exec(value.slice(0, end))
  if (!match) return
  return { mode: match[1] as '@' | '!', query: match[2], end, start: end - match[2].length - 1 }
}

// Merely pasting a string containing @ must not attach an application's
// metadata. Only explicit picks and preselected Shell entries are eligible.
export function mentions(text: string, ids: string[]) {
  if (!ids.length) return []
  // Keep the explicit selection when wrapping a reference in Markdown.
  const tokens = new Set<string>()
  for (const match of text.matchAll(/(?:^|[\s([|«“"'])([*_`~]*)@([\w.-]{1,128})(?=$|[\s\])|»”"',;:!?*~`])/gu)) {
    const id = match[2].replace(/\.+$/, '')
    tokens.add(id)
    if (match[1].endsWith('_')) tokens.add(id.replace(/_+$/, ''))
  }
  return [...new Set(ids.filter(id => tokens.has(id)))]
}

export function AttachedFiles({ items, busy, discard, appIds, detach }: {
  items: Attachment[]; busy: boolean; discard: (file: Attachment) => void; appIds: string[]; detach: (id: string) => void
}) {
  if (!items.length && !appIds.length) return null
  return <div className="draft-items">
    {appIds.map(id => <span className="draft-item" key={'app:' + id}>
      <AppIcon appId={id} className="size-4 rounded-[4px]" />
      <span className="truncate" title={'Контекст приложения · ' + id}>{id}</span>
      <IconButton title={'Убрать из контекста · ' + id} size="xs" disabled={busy} onClick={() => detach(id)}><X /></IconButton>
    </span>)}
    {items.map(file => <span className="draft-item" key={file.id}>
      <Paperclip />
      <span className="truncate" title={file.name}>{file.name}</span>
      <span className="shrink-0 text-xs text-muted">{Math.ceil(file.sizeBytes / 1024)} КБ</span>
      <IconButton title={'Убрать ' + file.name} size="xs" disabled={busy} onClick={() => discard(file)}><X /></IconButton>
    </span>)}
  </div>
}

type Props = {
  ref: RefObject<HTMLTextAreaElement | null>
  busy: boolean; files: Attachment[]; appIds: string[]
  change: (patch: { text?: string; appIds?: string[]; files?: Attachment[] }) => void
  prompts: () => void
}

export function useInputMenu({ ref, busy, files, appIds, change, prompts }: Props) {
  const browse = useRef<HTMLInputElement>(null)
  const caret = useRef<number | null>(null)
  useLayoutEffect(() => {
    if (caret.current === null || !ref.current) return
    const position = caret.current
    caret.current = null
    ref.current.focus()
    ref.current.setSelectionRange(position, position)
  })
  const [menu, open] = useState<'+' | Trigger>()
  const [index, highlight] = useState(0)
  const [uploading, setUploading] = useState(false)
  const sending = useRef<AbortController | null>(null)
  useEffect(() => () => sending.current?.abort(), [])
  const shortcut = typeof menu === 'object' ? menu : undefined
  const apps = shortcut?.mode === '@'
  const source = useData<{ apps?: App[]; prompts?: Prompt[] }>(shortcut ? apps ? 'inputs/apps' : 'inputs/prompts' : null)
  const choices: Item[] = apps
    ? (source.data?.apps ?? []).map(app => ({ title: app.displayName || app.id, info: app.id, insert: '@' + app.id, app: app.id }))
    : (source.data?.prompts ?? []).map(prompt => ({ title: prompt.name, info: prompt.text, insert: prompt.text }))
  const query = shortcut?.query.toLowerCase() || ''
  const visible = choices.filter(item => (item.title + ' ' + (item.app || '')).toLowerCase().includes(query))
  const current = index < visible.length ? index : 0
  useEffect(() => {
    document.getElementById('shortcut-' + current)?.scrollIntoView?.({ block: 'nearest' })
  }, [current, shortcut, visible.length])

  function typed(field: HTMLTextAreaElement) {
    open(field.selectionStart === field.selectionEnd ? trigger(field.value, field.selectionStart) : undefined)
    highlight(0)
  }
  function insert(value: string, start: number, end: number, app?: string) {
    const field = ref.current
    if (!field) return
    const text = field.value.slice(0, start) + value + field.value.slice(end)
    const ids = mentions(text, app ? [...appIds, app] : appIds)
    if (ids.length > 16) { toast.error('Можно выбрать до 16 приложений.'); return }
    change({ text, appIds: ids })
    open(undefined)
    caret.current = start + value.length
  }
  function begin(mode: '@' | '!') {
    const field = ref.current
    if (!field) return
    open({ mode, query: '', start: field.selectionStart, end: field.selectionEnd, search: true })
    highlight(0)
  }
  function pick(item: Item) {
    if (!shortcut || !ref.current) return
    const prefix = shortcut.search && shortcut.start && !/\s/.test(ref.current.value[shortcut.start - 1]) ? ' ' : ''
    const suffix = item.app && !/^\s/.test(ref.current.value.slice(shortcut.end)) ? ' ' : ''
    insert(prefix + item.insert + suffix, shortcut.start, shortcut.end, item.app)
  }
  function key(event: KeyboardEvent<HTMLTextAreaElement | HTMLInputElement>) {
    if (!shortcut || event.nativeEvent.isComposing || event.shiftKey || event.metaKey || event.ctrlKey || event.altKey) return false
    const count = visible.length
    if (event.key === 'Escape') open(undefined)
    else if (count && event.key === 'ArrowDown') highlight((current + 1) % count)
    else if (count && event.key === 'ArrowUp') highlight((current - 1 + count) % count)
    else if (count && (event.key === 'Enter' || (!shortcut.search && event.key === 'Tab'))) pick(visible[current])
    else if (event.key === 'Enter' && !source.data && !source.error) { /* wait for suggestions */ }
    else {
      if (!shortcut.search && ['Tab', 'ArrowLeft', 'ArrowRight', 'Home', 'End', 'Enter'].includes(event.key)) open(undefined)
      return false
    }
    event.preventDefault()
    return true
  }

  async function upload(selected: File[]) {
    if (!selected.length || busy || sending.current) return
    if (selected.length + files.length > 20) { toast.error('К сообщению можно прикрепить до 20 файлов.'); return }
    if (selected.some(file => !file.size || file.size > 25 * 1024 * 1024)) {
      toast.error('Выберите непустые файлы размером до 25 МБ каждый.')
      return
    }
    const job = sending.current = new AbortController()
    setUploading(true)
    open(undefined)
    const staged = [...files]
    try {
      for (const file of selected) {
        const item = await api<Attachment>('inputs/files?name=' + encodeURIComponent(file.name), 'POST',
          file, AbortSignal.any([job.signal, AbortSignal.timeout(120000)]))
        if (job.signal.aborted) return
        staged.push(item)
        change({ files: [...staged] })
      }
      ref.current?.focus()
    } catch (error) {
      if (!job.signal.aborted) toast.error(error instanceof Error ? error.message : 'Не удалось прикрепить файл.')
    } finally { sending.current = null; setUploading(false) }
  }
  function discard(file: Attachment) {
    change({ files: files.filter(item => item.id !== file.id) })
    void api('inputs/files/' + encodeURIComponent(file.id), 'DELETE').catch(() =>
      toast.error('Не удалось удалить временный файл. Harness очистит его в течение суток.'))
  }

  const active = shortcut && visible[current] ? 'shortcut-' + current : undefined
  const button = <>
    <Input type="file" multiple ref={browse} tabIndex={-1} aria-label="Выбрать файлы" className="hidden!" onChange={event => {
      void upload(Array.from(event.target.files ?? []))
      event.target.value = ''
    }} />
    <Popover.Root open={menu !== undefined} onOpenChange={state => open(state ? '+' : undefined)}>
      <Popover.Trigger asChild>
        <IconButton title="Добавить" className="open-add" disabled={busy || uploading}>
          {uploading ? <LoaderCircle className="motion-safe:animate-spin" /> : <Plus />}
        </IconButton>
      </Popover.Trigger>
      <Popover.Anchor className="pointer-events-none absolute left-1 top-0 size-px" />
      <Popover.Portal>
        <Popover.Content side="top" align="start" sideOffset={7} collisionPadding={12}
          className="draft-picker"
          onOpenAutoFocus={e => { if (shortcut) e.preventDefault() }}
          onCloseAutoFocus={e => e.preventDefault()}>
          {menu === '+' ? <div className="draft-actions">
            <Button variant="ghost" onClick={() => begin('@')}><Blocks />Приложение как контекст<kbd>@</kbd></Button>
            <Button variant="ghost" onClick={() => { open(undefined); browse.current?.click() }}><Paperclip />Добавить файл</Button>
            <Button variant="ghost" onClick={() => begin('!')}><FileText />Промпты<kbd>!</kbd></Button>
          </div> : shortcut && <>
          <div className="flex min-h-9 items-center gap-1.5 px-1 text-[13px] text-muted">
            {shortcut.search && <IconButton title="Назад к добавлению" size="xs" onClick={() => open('+')}><ArrowLeft /></IconButton>}
            <span className="flex-1 px-1 font-medium">{apps ? 'Контекст приложения' : 'Промпты'}</span>
            {!apps && <IconButton title="Настроить промпты" size="xs" onClick={() => { open(undefined); prompts() }}><Settings2 /></IconButton>}
          </div>
          {shortcut.search && <label className="draft-search"><Search />
            <Input autoFocus aria-label={apps ? 'Найти приложение' : 'Найти промпт'} placeholder={apps ? 'Название или ID' : 'Название промпта'}
              aria-controls="draft-choices" aria-activedescendant={active} value={shortcut.query} onKeyDown={key}
              onChange={event => { highlight(0); open({ ...shortcut, query: event.target.value }) }} />
          </label>}
          <div className="draft-choices" id="draft-choices" role="listbox" aria-label={apps ? 'Приложения' : 'Промпты'}>
            {source.error ? <Retry error={source.error} refresh={source.refresh} /> :
              !source.data ? <div className="p-3 text-muted">Загрузка…</div> :
              !visible.length ? <div className="p-3 text-muted">{!apps && !choices.length ? 'Добавьте промпты в настройках.' : 'Ничего не найдено'}</div> :
                visible.map((item, i) => <button key={item.app || item.title} id={'shortcut-' + i}
                  className={cn('draft-option', i === current && 'bg-soft')} onMouseMove={() => highlight(i)}
                  onMouseDown={e => e.preventDefault()} role="option" aria-selected={i === current} onClick={() => pick(item)}>
                  {item.app ? <AppIcon appId={item.app} /> : <FileText />}
                  <span className="min-w-0 flex-1">
                    <span className="block truncate font-medium">{item.title}</span>
                    <span className="block truncate text-xs text-muted">{item.info}</span>
                  </span>
                  {item.app && appIds.includes(item.app) && <Check className="text-active" />}
                </button>)}
          </div></>}
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  </>
  const inline = shortcut && !shortcut.search
  return { button, typed, key, upload, uploading, discard, insert, close: () => open(undefined),
    active: inline ? active : undefined, choices: inline ? 'draft-choices' : undefined }
}
