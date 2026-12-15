import { useState } from 'react'
import { ContextMenu, Dialog, DropdownMenu } from 'radix-ui'
import {
  Activity, ChevronDown, ChevronRight, CircleAlert, Clock3, Ellipsis, Inbox, LogOut,
  MessageSquare, Moon, PanelLeft, Pencil, Settings, SquarePen, Sun, Trash2, WifiOff, X,
} from 'lucide-react'
import { read, save } from './api'
import type { Chat } from './model'
import { Badge, Button, IconButton, Logo, Retry, cn } from './ui'

export type ChatAction = { chat: Chat; type: 'rename' | 'delete' }
type SidebarProps = {
  chats?: Chat[]; error?: Error; refresh: () => void
  current: string; select: (id: string) => void; manage: (action: ChatAction) => void
  dark: boolean; toggle: () => void; settings: () => void; logout: () => void
  close: () => void; mobile: boolean; open: boolean
}

function StatusIcon({ chat }: { chat: Chat }) {
  if (chat.pendingCount) return <CircleAlert className="text-caution" aria-label="Требуется ответ" />
  switch (chat.status) {
    case 'running': return <Activity className="live text-active" aria-label="Агент работает" />
    case 'queued': return <Clock3 aria-label="В очереди" />
    case 'error': return <CircleAlert className="text-danger" aria-label="Ошибка" />
    case 'interrupted': return <WifiOff aria-label="Прервано" />
    default: return <MessageSquare />
  }
}

function ChatRow({ chat, selected, select, manage }: {
  chat: Chat; selected: boolean; select: () => void; manage: SidebarProps['manage']
}) {
  const title = chat.title || 'Новый чат'
  const items = (Item: typeof DropdownMenu.Item) => <>
    <Item onSelect={() => manage({ chat, type: 'rename' })}><Pencil />Переименовать</Item>
    <Item className="text-danger" onSelect={() => manage({ chat, type: 'delete' })}><Trash2 />Удалить</Item>
  </>
  return <ContextMenu.Root>
    <ContextMenu.Trigger asChild>
      <div className={cn('group flex min-w-0 items-center rounded-lg px-1.5', selected ? 'bg-selected text-ink' : 'hover:bg-soft')}>
        <button className="flex min-w-0 flex-1 items-center gap-2.5 px-1 py-2 text-left"
          aria-current={selected ? 'page' : undefined} onClick={select}>
          <StatusIcon chat={chat} /><span title={title} className="truncate">{title}</span>
        </button>
        <DropdownMenu.Root>
          <DropdownMenu.Trigger asChild>
            <IconButton title={'Действия · ' + title} size="xs"
              className="opacity-0 group-hover:opacity-100 focus-visible:opacity-100 data-[state=open]:opacity-100 [@media(hover:none)]:opacity-100">
              <Ellipsis />
            </IconButton>
          </DropdownMenu.Trigger>
          <DropdownMenu.Portal>
            <DropdownMenu.Content className="menu" align="end">{items(DropdownMenu.Item)}</DropdownMenu.Content>
          </DropdownMenu.Portal>
        </DropdownMenu.Root>
      </div>
    </ContextMenu.Trigger>
    <ContextMenu.Portal>
      <ContextMenu.Content className="menu">{items(ContextMenu.Item)}</ContextMenu.Content>
    </ContextMenu.Portal>
  </ContextMenu.Root>
}

const clampWidth = (width: number) => Math.min(Math.max(222, width), 450, window.innerWidth * .45)

export function Sidebar({ chats, current, select, close, open, mobile, manage, settings, logout, dark, toggle, error, refresh }: SidebarProps) {
  const [width, setWidth] = useState(Number(read('width')) || 286)
  const [expanded, expand] = useState(true)
  const [pendingOnly, filter] = useState(false)
  const pending = chats?.filter(chat => chat.pendingCount) ?? []
  const showingPending = pending.length > 0 && pendingOnly
  const resize = (input: number) => {
    const next = clampWidth(input)
    save('width', String(next))
    setWidth(next)
  }
  const nav = <nav aria-label="Навигация" className="flex h-full flex-col bg-panel text-nav">
    <div className="bar gap-2.5 px-5">
      <Logo /><h1 className="flex-1 text-[19px] font-semibold tracking-tight text-ink">Harness</h1>
      <IconButton title={mobile ? 'Закрыть меню' : 'Свернуть меню'} onClick={close}>
        {mobile ? <X /> : <PanelLeft />}
      </IconButton>
    </div>
    <div className="flex flex-col gap-3 p-4">
      <Button onClick={() => { filter(false); select('') }}><SquarePen />Новый чат</Button>
      {!!pending.length && <Button variant="ghost" className={cn('justify-start text-nav', showingPending && 'bg-soft')}
        aria-pressed={showingPending} onClick={() => { expand(true); filter(!showingPending) }}>
        <Inbox />Требует внимания<Badge className="ml-auto" variant="warning">{pending.length}</Badge>
      </Button>}
    </div>
    <div className="mx-2.5 flex min-h-0 flex-1 flex-col border-t py-2">
      <button className="flex items-center gap-1 px-2 py-3 text-xs font-semibold tracking-widest text-muted uppercase"
        aria-expanded={expanded} onClick={() => expand(!expanded)}>
        {expanded ? <ChevronDown className="size-3" /> : <ChevronRight className="size-3" />}Чаты
        <span className="ml-auto pr-2">{showingPending ? pending.length : chats?.length}</span>
      </button>
      {error && <Retry error={error} refresh={refresh} />}
      {expanded && <div className="space-y-0.5 overflow-auto">
        {(showingPending ? pending : chats)?.map(chat =>
          <ChatRow key={chat.id} chat={chat} selected={chat.id === current} select={() => select(chat.id)} manage={manage} />)}
        {chats?.length === 0 && <p className="p-3 text-sm text-muted">Пока нет чатов</p>}
      </div>}
    </div>
    <footer className="bar gap-1 border-t px-3">
      <Button variant="ghost" className="min-w-0 flex-1 justify-start px-2 text-nav" onClick={settings}>
        <Settings />Настройки
      </Button>
      <IconButton title={dark ? 'Светлая тема' : 'Тёмная тема'} onClick={toggle}>{dark ? <Sun /> : <Moon />}</IconButton>
      <IconButton title="Выйти" onClick={logout}><LogOut /></IconButton>
    </footer>
  </nav>

  if (mobile) return <Dialog.Root open={open} onOpenChange={next => { if (!next) close() }}>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-10 bg-slate-950/45" />
      <Dialog.Content className="fixed inset-y-0 left-0 z-20 w-76 max-w-[90vw]" aria-describedby={undefined}>
        <Dialog.Title className="sr-only">Меню Harness</Dialog.Title>{nav}
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>
  return open && <aside className="relative max-w-[45vw] shrink-0 border-r" style={{ width }}>
    {nav}
    <div className="resizer" role="separator" aria-label="Ширина панели" tabIndex={0} aria-orientation="vertical"
      aria-valuenow={Math.round(clampWidth(width))} aria-valuemin={222} aria-valuemax={Math.floor(clampWidth(450))}
      onPointerDown={event => event.currentTarget.setPointerCapture(event.pointerId)}
      onPointerMove={event => { if (event.currentTarget.hasPointerCapture(event.pointerId)) resize(event.clientX) }}
      onDoubleClick={() => resize(286)}
      onKeyDown={event => {
        if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') resize(clampWidth(width) + (event.key === 'ArrowLeft' ? -12 : 12))
      }} />
  </aside>
}
