import { useEffect, useMemo, useState } from 'react'
import { ContextMenu, Dialog, DropdownMenu } from 'radix-ui'
import {
  Activity, ChevronDown, ChevronRight, CircleAlert, CircleCheck, Clock3, Ellipsis, Inbox, LogOut,
  Folder, FolderOpen, FolderPlus, GitFork, GitPullRequest, MessagesSquare, Pin, Plus,
  MessageSquare, Moon, PanelLeft, Pencil, Settings, SquarePen, Sun, Trash2, WifiOff, X,
} from 'lucide-react'
import { read, save } from './api'
import type { Chat } from './model'
import { Badge, Button, IconButton, Logo, Retry, cn } from './ui'
import { AreaMenu, areaItems, linkItems, type AreaControls } from './WorkspaceActions'
import { groupChats, type Workspace } from './workspaces'

export type ChatAction = { chat: Chat; type: 'rename' | 'delete' }
type SidebarProps = {
  chats?: Chat[]; error?: Error; refresh: () => void
  current: string; select: (id: string) => void; manage: (action: ChatAction) => void
  dark: boolean; toggle: () => void; settings: () => void; logout: () => void
  close: () => void; mobile: boolean; open: boolean
  areas: Workspace[]; controls: AreaControls; currentArea?: string
  pulls: boolean; showPulls: () => void; openCount?: number
}

function StatusIcon({ chat }: { chat: Chat }) {
  if (chat.pendingCount) return <CircleAlert className="text-caution" aria-label="Требуется ответ" />
  switch (chat.status) {
    case 'running': return <Activity className="live text-active" aria-label="Агент работает" />
    case 'queued': return <Clock3 aria-label="В очереди" />
    case 'error': return <CircleAlert className="text-danger" aria-label="Ошибка" />
    case 'interrupted': return <WifiOff aria-label="Прервано" />
    default: return chat.linkKind === 'delegate' ? <GitFork aria-label="Делегирование" />
      : chat.linkKind === 'consult' ? <MessagesSquare aria-label="Консультация" /> : <MessageSquare />
  }
}

function ChatRow({ chat, selected, select, manage, controls }: {
  chat: Chat; selected: boolean; select: () => void; manage: SidebarProps['manage']
  controls: AreaControls
}) {
  const title = chat.title || 'Новый чат'
  const items = (Item: typeof DropdownMenu.Item) => <>
    <Item onSelect={() => manage({ chat, type: 'rename' })}><Pencil />Переименовать</Item>
    {linkItems(Item, chat, controls)}
    <Item className="text-danger" onSelect={() => manage({ chat, type: 'delete' })}><Trash2 />Удалить</Item>
  </>
  return <ContextMenu.Root>
    <ContextMenu.Trigger asChild>
      <div className={cn('group flex min-w-0 items-center rounded-lg px-1.5', selected ? 'bg-selected text-ink' : 'hover:bg-soft',
        chat.workspaceId && 'pl-5 text-[13px]')}>
        <button className="flex min-w-0 flex-1 items-center gap-2.5 px-1 py-2 text-left"
          onKeyDown={event => { if (event.key === 'Delete') manage({ chat, type: 'delete' }) }}
          aria-current={selected ? 'page' : undefined} onClick={select}>
          {chat.workspaceId && !chat.linkKind && !chat.pendingCount && chat.status === 'idle'
            ? <span className="mx-1.5 size-1.5 shrink-0 rounded-full bg-muted/40" /> : <StatusIcon chat={chat} />}
          <span title={title} className="truncate">{title}</span>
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

function Group({ title, count, expanded, toggle }: { title: string; count: number; expanded: boolean; toggle: () => void }) {
  return <button className="flex w-full items-center gap-1 px-2 py-3 text-xs font-semibold tracking-widest text-muted uppercase"
    aria-expanded={expanded} onClick={toggle}>
    {expanded ? <ChevronDown className="size-3" /> : <ChevronRight className="size-3" />}{title}
    <span className="ml-auto pr-2">{count}</span>
  </button>
}

function FolderRow({ folder, controls, expanded, toggle, active }: {
  folder: ReturnType<typeof groupChats>['folders'][number]; controls: AreaControls
  expanded: boolean; toggle: () => void; active: boolean
}) {
  const { area, running, pending } = folder
  const removing = !!area.deleteRequestId
  const quickDelete = removing || area.completed
  const Icon = running ? Activity : quickDelete ? CircleCheck : expanded ? FolderOpen : Folder
  const label = removing ? 'Удаление' : running ? 'Агент работает' : area.completed ? 'Завершена' : 'Открыта'
  return <ContextMenu.Root>
    <ContextMenu.Trigger asChild>
      <div className={cn('group flex items-center rounded-lg px-1.5 hover:bg-soft', active && 'bg-selected')}>
        <button className={cn('flex min-w-0 flex-1 items-center gap-1.5 py-2.5 text-left font-medium',
          quickDelete ? 'text-muted' : 'text-ink')}
          aria-expanded={expanded} aria-label={area.title} title={area.title + ' · ' + label}
          onKeyDown={event => { if (event.key === 'Delete') controls.manage({ type: 'delete', area }) }}
          onClick={toggle}>
          {expanded ? <ChevronDown className="size-3 text-muted" /> : <ChevronRight className="size-3 text-muted" />}
          <Icon aria-label={label} className={running ? 'live text-active' : 'text-muted'} />
          <span className="truncate">{area.title}</span>
          {area.pinned && <Pin aria-label="Закреплена" className="size-3 text-muted" />}
        </button>
        {!expanded && pending > 0 ? <Badge className="mr-1" variant="warning">{pending}</Badge> :
          <IconButton title={(quickDelete ? 'Удалить · ' : 'Новый чат · ') + area.title} size="xs"
            className="opacity-0 group-hover:opacity-100 focus-visible:opacity-100 [@media(hover:none)]:hidden"
            onClick={() => quickDelete ? controls.manage({ type: 'delete', area }) : controls.start(area.id)}>
            {quickDelete ? <Trash2 /> : <Plus />}
          </IconButton>}
        <div className="[@media(hover:hover)]:hidden"><AreaMenu area={area} controls={controls} /></div>
      </div>
    </ContextMenu.Trigger>
    <ContextMenu.Portal>
      <ContextMenu.Content className="menu">{areaItems(ContextMenu.Item, area, controls)}</ContextMenu.Content>
    </ContextMenu.Portal>
  </ContextMenu.Root>
}

const clampWidth = (width: number) => Math.min(Math.max(222, width), 450, window.innerWidth * .45)

export function Sidebar({ chats, current, select, close, open, mobile, manage, settings, logout, dark, toggle, error, refresh,
  areas, currentArea, controls, pulls, showPulls, openCount }: SidebarProps) {
  const [width, setWidth] = useState(Number(read('width')) || 286)
  const [expanded, expand] = useState(true)
  const [pendingOnly, filter] = useState(false)
  const [visible, show] = useState(true)
  const [opened, setOpened] = useState<Record<string, boolean>>({})
  useEffect(() => {
    if (currentArea) {
      show(true)
      setOpened(old => ({ ...old, [currentArea]: true }))
    }
  }, [currentArea, current])
  const pending = chats?.filter(chat => chat.pendingCount) ?? []
  const showingPending = pending.length > 0 && pendingOnly && !pulls
  const { loose, folders } = useMemo(() => groupChats(chats ?? [], areas), [chats, areas])
  const row = (chat: Chat) => <ChatRow key={chat.id} chat={chat} selected={!pulls && chat.id === current}
    select={() => select(chat.id)} manage={manage} controls={controls} />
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
    <div className="flex flex-col gap-1 p-3.5">
      <div className="mb-2 flex">
        <Button className="flex-1 rounded-r-none" onClick={() => { filter(false); select('') }}><SquarePen />Новый чат</Button>
        <DropdownMenu.Root>
          <DropdownMenu.Trigger asChild>
            <Button className="rounded-l-none border-l border-black/15 px-2.5" aria-label="Варианты создания чата и области"><ChevronDown /></Button>
          </DropdownMenu.Trigger>
          <DropdownMenu.Portal>
            <DropdownMenu.Content className="menu" align="end">
              <DropdownMenu.Item onSelect={() => { filter(false); controls.manage({ type: 'create' }) }}>
                <FolderPlus />Новая рабочая область
              </DropdownMenu.Item>
            </DropdownMenu.Content>
          </DropdownMenu.Portal>
        </DropdownMenu.Root>
      </div>
      {!!pending.length && <Button variant="ghost" className={cn('justify-start text-nav', showingPending && 'bg-soft')}
        aria-pressed={showingPending} onClick={() => { if (pulls) select(current); expand(true); filter(!showingPending) }}>
        <Inbox />Требует внимания<Badge className="ml-auto" variant="warning">
          {pending.reduce((count, chat) => count + (chat.pendingCount ?? 0), 0)}
        </Badge>
      </Button>}
      <Button variant="ghost" className={cn('justify-start text-nav', pulls && 'bg-selected text-ink')}
        aria-label="Pull requests" aria-current={pulls ? 'page' : undefined} onClick={() => { filter(false); showPulls() }}>
        <GitPullRequest />Pull requests<span className="ml-auto text-xs text-muted">{openCount}</span>
      </Button>
    </div>
    <div className="mx-2.5 min-h-0 flex-1 overflow-y-auto border-t py-2">
      <Group title="Чаты" count={showingPending ? pending.length : loose.length}
        expanded={expanded} toggle={() => expand(!expanded)} />
      {error && <Retry error={error} refresh={refresh} />}
      {expanded && <div className="space-y-0.5">
        {(showingPending ? pending : loose).map(row)}
        {chats && !loose.length && !showingPending && <p className="p-3 text-sm text-muted">Пока нет чатов</p>}
      </div>}
      {!showingPending && <div className="mt-2 border-t pt-2">
        <Group title="Рабочие области" count={areas.length} expanded={visible} toggle={() => show(!visible)} />
        {visible && folders.map(folder => {
          const { area, members } = folder
          const shown = !!opened[area.id]
          return <div key={area.id} className="mb-1">
            <FolderRow folder={folder} expanded={shown} active={!pulls && !current && currentArea === area.id}
              controls={controls} toggle={() => setOpened(old => ({ ...old, [area.id]: !shown }))} />
            {shown && members.map(row)}
            {shown && <Button variant="ghost" size="sm"
              className={cn('ml-5 text-xs', !!members.length && 'sr-only focus:not-sr-only')}
              onClick={() => controls.open(area.id)}><FolderOpen />Открыть область</Button>}
          </div>
        })}
        {visible && !folders.length && <Button variant="ghost" size="sm" onClick={() => controls.manage({ type: 'create' })}>
          <FolderPlus />Новая рабочая область
        </Button>}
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
