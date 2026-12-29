import { useEffect, useMemo, useState, type KeyboardEvent, type ReactNode } from 'react'
import { ContextMenu, Dialog, DropdownMenu } from 'radix-ui'
import {
  ChevronDown, ChevronRight, CircleAlert, CircleCheck, CirclePause, Clock3, Ellipsis, Inbox, LogOut, Search,
  Folder, FolderOpen, FolderPlus, GitFork, GitPullRequest, MessagesSquare, Pin, Plus,
  MessageSquare, PanelLeft, Pencil, Settings, SquarePen, Trash2, X,
  CircleHelp, FilePen, GitBranch, GitMerge, GitPullRequestClosed, GitPullRequestDraft,
} from 'lucide-react'
import { api, read, save } from './api'
import { McpBadge } from './McpCatalog'
import { ThemeMenu } from './Theme'
import type { Chat } from './model'
import { Input } from './controls'
import { Badge, Button, IconButton, Logo, Modal, Retry, cn } from './ui'
import { AreaMenu, areaItems, linkItems, type AreaControls } from './WorkspaceActions'
import { groupChats, type Workspace, type WorkspaceSummary } from './workspaces'
import './navigation.css'

export type ChatAction = { chat: Chat; type: 'rename' | 'delete' }
type SidebarProps = {
  chats?: Chat[]; error?: Error; refresh: () => void
  current: string; select: (id: string, messageId?: string) => void; manage: (action: ChatAction) => void
  settings: () => void; logout: () => void
  close: () => void; mobile: boolean; open: boolean
  areas: Workspace[]; controls: AreaControls; currentArea?: string
  pulls: boolean; showPulls: () => void; openCount?: number
  attention: boolean; showAttention: () => void; settingsActive: boolean
}

function confirmDelete(event: KeyboardEvent, remove: () => void) {
  if (event.key !== 'Delete' || event.repeat || event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return
  event.preventDefault()
  remove()
}

function Running() {
  const wave = 'M1.8 12H6.6Q7.3 12 7.5 11.3L10.1 3.2Q10.4 2.3 10.65 3.2L14.4 20.8Q14.65 21.7 14.95 20.8L17.45 12.7Q17.65 12 18.4 12H22.2'
  return <svg className="nav-activity" aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor"
    strokeLinecap="round" strokeLinejoin="round">
    <path d={wave} /><path d={wave} pathLength="100" />
  </svg>
}

function StatusIcon({ chat }: { chat: Chat }) {
  if (chat.pendingCount) return <CircleAlert className="text-caution" aria-label="Требуется ответ" />
  switch (chat.status) {
    case 'running': return <span className="nav-dot is-running" role="img" aria-label="Агент работает" />
    case 'queued': return <Clock3 className="text-caution" aria-label="В очереди" />
    case 'error': return <CircleAlert className="text-danger" aria-label="Ошибка" />
    case 'interrupted': return <CirclePause className="text-caution" aria-label="Работа остановлена" />
    default: return chat.linkKind === 'delegate' ? <GitFork aria-label="Делегирование" />
      : chat.linkKind === 'consult' ? <MessagesSquare aria-label="Консультация" />
      : chat.workspaceId ? <span className="nav-dot" /> : <MessageSquare />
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
      <div className={cn('nav-chat', !!chat.workspaceId && 'member', !!chat.parentId && 'child')}>
        <button className="nav-chat-link" title={title} aria-keyshortcuts="Delete"
          onKeyDown={event => confirmDelete(event, () => manage({ chat, type: 'delete' }))}
          aria-current={selected ? 'page' : undefined} onClick={select}>
          <StatusIcon chat={chat} />
          <span className="min-w-0 flex-1 truncate">{title}</span>
        </button>
        <DropdownMenu.Root>
          <DropdownMenu.Trigger asChild>
            <IconButton title={'Действия · ' + title} size="xs" className="nav-action">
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

function Group({ title, count, expanded, toggle, create }: {
  title: string; count: number; expanded: boolean; toggle: () => void; create?: () => void
}) {
  return <div className="nav-group">
    <button aria-expanded={expanded} onClick={toggle} aria-label={title} className="nav-toggle">
      {expanded ? <ChevronDown /> : <ChevronRight />}{title}
      <span className="nav-count">{count}</span>
    </button>
    {create && <IconButton size="xs" className="nav-action" title="Создать рабочую область" onClick={create}><Plus /></IconButton>}
  </div>
}

const codeStates = {
  changes: [FilePen, 'text-orange-600 [.dark_&]:text-orange-400', 'Есть незакоммиченные изменения'],
  branch: [GitBranch, 'text-muted', 'Есть коммиты вне PR'],
  draft: [GitPullRequestDraft, 'text-muted', 'Черновик PR'],
  open: [GitPullRequest, 'text-link', 'PR открыт, ожидаются проверки или ревью'],
  failed: [GitPullRequest, 'text-danger', 'Нужны исправления или повторная проверка'],
  ready: [GitPullRequest, 'text-active', 'Проверки пройдены, ожидается слияние'],
  merged: [GitMerge, 'text-violet-600 [.dark_&]:text-violet-400', 'Все изменения влиты'],
  closed: [GitPullRequestClosed, 'text-muted', 'PR закрыт без слияния'],
  unknown: [CircleHelp, 'text-muted', 'Нет актуальных данных Git'],
} as const

function indicators(summary?: WorkspaceSummary | null) {
  if (!summary) return {}
  const { progress, codeStatus, merged, open, drafts, closed } = summary
  const state = codeStatus && codeStates[codeStatus]
  if (!progress && !state) return {}
  const done = progress && progress.completed + progress.skipped
  const details = [
    progress && `Выполнено ${progress.completed} из ${progress.total}` + (progress.skipped ? `, пропущено ${progress.skipped}` : ''),
    state && state[2],
    merged && `Влито PR — ${merged}`, open && `Открыто PR — ${open}`, drafts && `Черновиков — ${drafts}`,
    closed && `Закрыто без слияния — ${closed}`,
  ].filter(Boolean).join(' · ')
  const Status = state && state[0]
  const content = <span className="nav-indicators" title={details} aria-hidden="true">
    {progress && <span className={done === progress.total ? 'text-active' : 'text-muted'}>{done}/{progress.total}</span>}
    {Status && <Status className={state[1]} />}
  </span>
  return { details, content }
}

function FolderRow({ folder, controls, expanded, toggle, active, select }: {
  folder: ReturnType<typeof groupChats>['folders'][number]; controls: AreaControls
  expanded: boolean; toggle: () => void; active: boolean; select: SidebarProps['select']
}) {
  const { area, members, pending, running, finished } = folder
  const removing = !!area.deleteRequestId
  const Icon = finished ? CircleCheck : expanded ? FolderOpen : Folder
  const label = removing ? 'Удаление' : area.pendingWorkflow ? 'Ждём подтверждения Core'
    : running ? 'Агент работает' : area.completed ? 'Завершена' : 'Открыта'
  const { details, content } = indicators(finished ? null : area.summary)
  const description = details ? label + ' · ' + details : label
  return <ContextMenu.Root>
    <ContextMenu.Trigger asChild>
      <div className={cn('nav-folder', active && 'selected', finished && 'finished')}>
        <button className="nav-folder-link" aria-keyshortcuts="Delete" aria-description={description}
          aria-expanded={expanded} aria-label={area.title} title={area.title + ' · ' + description}
          onKeyDown={event => confirmDelete(event, () => controls.manage({ type: 'delete', area }))}
          onClick={toggle}>
          {expanded ? <ChevronDown className="nav-caret" /> : <ChevronRight className="nav-caret" />}
          {running ? <Running /> : <Icon className="text-muted" />}
          <span className="truncate">{area.title}</span>
          {area.pinned && <Pin aria-label="Закреплена" className="size-[13px] rotate-[32deg] text-muted" />}
          {content}
        </button>
        {area.pendingWorkflow && !removing ? <IconButton title={'Проверить статус · ' + area.title} size="xs"
          className="nav-action" onClick={() => controls.open(area.id)}><CircleAlert /></IconButton>
          : !expanded && pending > 0 ? <button className="nav-pending" aria-label={'Требует внимания · ' + area.title + ' · ' + pending}
          onClick={() => select(members.find(chat => chat.pendingCount)!.id)}>
          <Badge variant="warning">{pending}</Badge></button> :
          <IconButton title={(finished ? 'Удалить · ' : 'Новый чат · ') + area.title} size="xs"
            className={cn('nav-action', finished && 'nav-remove')}
            onClick={() => finished ? controls.manage({ type: 'delete', area }) : controls.start(area.id)}>
            {finished ? <Trash2 /> : <Plus />}
          </IconButton>}
        <div className="nav-touch"><AreaMenu area={area} controls={controls} /></div>
      </div>
    </ContextMenu.Trigger>
    <ContextMenu.Portal>
      <ContextMenu.Content className="menu">{areaItems(ContextMenu.Item, area, controls)}</ContextMenu.Content>
    </ContextMenu.Portal>
  </ContextMenu.Root>
}

// Both rails return to the responsive default when reset, even after a
// viewport change. Remember only an explicitly chosen width.
export function ResizablePane({ side, label, children }: {
  side: 'left' | 'right'; label?: string; children: ReactNode
}) {
  const left = side === 'left'
  const key = left ? 'width' : 'inspector'
  const [size, setSize] = useState(() => Number(read(key)))
  const [viewport, setViewport] = useState(window.innerWidth)
  useEffect(() => {
    const changed = () => setViewport(window.innerWidth)
    window.addEventListener('resize', changed)
    return () => window.removeEventListener('resize', changed)
  }, [])
  const min = left ? 222 : 302
  const max = left ? Math.floor(Math.min(450, viewport * .34)) : Math.floor(Math.min(540, viewport * .33))
  const initial = left ? viewport >= 1550 ? 296 : viewport > 1360 ? 274 : 254
    : viewport >= 1550 ? 368 : viewport > 1360 ? 344 : 316
  const clamp = (n: number) => Math.round(Math.max(min, Math.min(n, max)))
  const width = clamp(size || initial)
  const resize = (input?: number) => {
    const next = input == null ? 0 : clamp(input)
    save(key, next ? String(next) : null)
    setSize(next)
  }
  return <aside aria-label={label} className={cn('relative shrink-0', left ? 'border-r' : 'border-l')} style={{ width }}>
    {children}
    <div className={cn('resizer', !left && 'right-auto left-[-4px]')} role="separator" tabIndex={0}
      aria-label={left ? 'Ширина панели' : 'Ширина области'} aria-orientation="vertical"
      aria-valuenow={width} aria-valuemin={min} aria-valuemax={max}
      onPointerDown={event => event.currentTarget.setPointerCapture(event.pointerId)}
      onPointerMove={event => {
        if (event.currentTarget.hasPointerCapture(event.pointerId)) resize(left ? event.clientX : viewport - event.clientX)
      }}
      onDoubleClick={() => resize()}
      onKeyDown={event => {
        if (event.key === 'Home') resize()
        if (event.key === 'ArrowLeft' || event.key === 'ArrowRight')
          resize(width + ((event.key === 'ArrowLeft') === left ? -12 : 12))
      }} />
  </aside>
}

type Hit = { chatId: string; messageId: string; excerpt: string }
function ChatSearch({ close, chats, areas, select }: {
  close: () => void; chats: Chat[]; areas: Workspace[]; select: SidebarProps['select']
}) {
  const [value, setValue] = useState('')
  const [result, setResult] = useState<{ query: string; hits: Hit[]; error?: string }>()
  const query = value.trim()
  useEffect(() => {
    if (!query) return
    const controller = new AbortController()
    const timer = window.setTimeout(async () => {
      try {
        const { hits } = await api<{ hits: Hit[] }>('search', 'POST', { query },
          AbortSignal.any([controller.signal, AbortSignal.timeout(15_000)]))
        if (!controller.signal.aborted) setResult({ query, hits })
      } catch (error) {
        if (!controller.signal.aborted) setResult({ query, hits: [], error: (error as Error).message })
      }
    }, 250)
    return () => { controller.abort(); clearTimeout(timer) }
  }, [query])
  const active = query && result?.query === query ? result : undefined
  const hits = new Map(active?.hits?.map(hit => [hit.chatId, hit]))
  const titles = new Map(areas.map(a => [a.id, a.title]))
  const matches = chats.filter(chat => !query || hits.has(chat.id)
    || [chat.title, titles.get(chat.workspaceId ?? '')].some(text => text?.toLowerCase().includes(query.toLowerCase())))
  return <Modal title="Поиск по чатам" close={close}>
    <Input type="search" autoFocus maxLength={256} aria-label="Поиск по чатам" placeholder="Название или текст сообщения"
      value={value} onChange={event => setValue(event.target.value)} />
    <div className="mt-3 max-h-[50dvh] overflow-y-auto">
      {matches.map(chat => {
        const hit = hits.get(chat.id)
        return <button key={chat.id} className="nav-hit" onClick={() => { close(); select(chat.id, hit?.messageId) }}>
          <MessageSquare />
          <span className="min-w-0 flex-1">
            <span className="block truncate">{chat.title || 'Новый чат'}</span>
            <small>{titles.get(chat.workspaceId ?? '') || 'Чаты'}</small>
            {hit && <span className="line-clamp-2 text-[13px] wrap-anywhere text-nav">{hit.excerpt}</span>}
          </span><ChevronRight />
        </button>
      })}
      <div role="status" className="text-sm text-muted">
        {active?.error ? 'Поиск по тексту недоступен. ' + active.error
          : query && !active ? 'Ищем в сообщениях…' : !matches.length ? 'Чаты не найдены' : ''}
      </div>
    </div>
  </Modal>
}

// The API orders chats by activity. Keep that order among siblings but
// render a consultation or delegation immediately below its source chat.
function ordered(members: Chat[]) {
  const children = new Map<string, Chat[]>()
  const byId = new Map(members.map(chat => [chat.id, chat]))
  const roots: Chat[] = []
  for (const chat of members) {
    if (!chat.parentId || !byId.has(chat.parentId)) roots.push(chat)
    else {
      const group = children.get(chat.parentId) ?? []
      group.push(chat)
      children.set(chat.parentId, group)
    }
  }
  const output: Chat[] = []
  const pending = roots.reverse()
  while (pending.length) {
    const chat = pending.pop()!
    output.push(chat)
    const group = children.get(chat.id)
    if (group) pending.push(...group.reverse())
  }
  return output.length === members.length ? output : members
}

export function Sidebar({ chats, current, select, close, open, mobile, manage, settings, logout, error, refresh,
  areas, currentArea, controls, pulls, showPulls, openCount, attention, showAttention, settingsActive }: SidebarProps) {
  const [expanded, expand] = useState(true)
  const [full, showAll] = useState(false)
  const [search, find] = useState(false)
  const [visible, show] = useState(true)
  const [opened, setOpened] = useState<Record<string, boolean>>({})
  const browsing = !pulls && !attention && !settingsActive
  const { loose, folders } = useMemo(() => groupChats(chats ?? [], areas), [chats, areas])
  const position = loose.findIndex(chat => chat.id === current)
  useEffect(() => {
    if (currentArea) {
      show(true)
      setOpened(old => ({ ...old, [currentArea]: true }))
    } else if (current) expand(true)
  }, [currentArea, current])
  useEffect(() => { if (position >= 4) showAll(true) }, [position, current])
  useEffect(() => {
    const shortcut = (event: globalThis.KeyboardEvent) => {
      if (!(event.ctrlKey || event.metaKey) || event.code !== 'KeyK' || event.altKey || event.shiftKey) return
      if (document.querySelector('[role="dialog"]:not(.nav-drawer)')) return
      event.preventDefault()
      find(true)
    }
    window.addEventListener('keydown', shortcut)
    return () => window.removeEventListener('keydown', shortcut)
  }, [])
  const pending = chats?.reduce((sum, chat) => sum + (chat.pendingCount ?? 0), 0) ?? 0
  const row = (chat: Chat) => <ChatRow key={chat.id} chat={chat} selected={browsing && chat.id === current}
    select={() => select(chat.id)} manage={manage} controls={controls} />
  const nav = <nav aria-label="Навигация" className="harness-nav">
    <div className="bar gap-2.5 border-b pr-4 pl-[19px]">
      <Logo /><h1 className="flex-1 text-[19px] font-semibold tracking-tight text-ink">Harness</h1>
      <IconButton title={mobile ? 'Закрыть меню' : 'Свернуть меню'} onClick={close}>
        {mobile ? <X /> : <PanelLeft />}
      </IconButton>
    </div>
    <div className="nav-top">
      <div className="nav-start">
        <Button className="flex-1 rounded-r-none px-1" onClick={() => select('')}><SquarePen />Новый чат</Button>
        <DropdownMenu.Root>
          <DropdownMenu.Trigger asChild>
            <Button className="rounded-l-none border-l border-black/15 px-2" aria-label="Варианты создания чата и области"><ChevronDown /></Button>
          </DropdownMenu.Trigger>
          <DropdownMenu.Portal>
            <DropdownMenu.Content className="menu" align="end">
              <DropdownMenu.Item onSelect={() => controls.manage({ type: 'create' })}>
                <FolderPlus />Новая рабочая область
              </DropdownMenu.Item>
            </DropdownMenu.Content>
          </DropdownMenu.Portal>
        </DropdownMenu.Root>
        <IconButton variant="outline" aria-keyshortcuts="Control+k Meta+k" title="Поиск по чатам · Ctrl K"
          onClick={() => find(true)}><Search /></IconButton>
      </div>
      <button className="nav-entry" aria-current={attention ? 'page' : undefined} onClick={showAttention}>
        <Inbox />Требует внимания{pending > 0 && <Badge className="ml-auto" variant="warning">{pending}</Badge>}
      </button>
      <button className="nav-entry" aria-label="Pull requests" aria-current={pulls ? 'page' : undefined} onClick={showPulls}>
        <GitPullRequest /><span className="flex-1 truncate">Pull requests</span>
        {openCount != null && <span className="min-w-5 shrink-0 text-center text-xs text-muted">{openCount}</span>}
      </button>
    </div>
    <div className="nav-list">
      <Group title="Чаты" count={loose.length} expanded={expanded} toggle={() => expand(!expanded)} />
      {error && <Retry error={error} refresh={refresh} />}
      {expanded && <>
        {(full ? loose : loose.slice(0, 4)).map(row)}
        {loose.length > 4 && <button className="nav-more" onClick={() => showAll(!full)}>
          {full ? 'Свернуть' : 'Все чаты · ' + loose.length}</button>}
        {chats && !loose.length && <p className="px-2 py-1 text-xs text-muted">Нет чатов вне областей</p>}
      </>}
      <Group title="Рабочие области" count={areas.length} expanded={visible} toggle={() => show(!visible)}
        create={() => controls.manage({ type: 'create' })} />
      {visible && folders.map(folder => {
        const { area, members } = folder
        const shown = !!opened[area.id]
        return <div key={area.id} className="nav-tree">
          <FolderRow folder={folder} expanded={shown} active={browsing && currentArea === area.id && (!shown || !current)}
            controls={controls} select={select} toggle={() => {
              if (!members.length) controls.open(area.id)
              else setOpened(old => ({ ...old, [area.id]: !shown }))
            }} />
          {shown && ordered(members).map(row)}
        </div>
      })}
      {visible && !folders.length && <button className="nav-more" onClick={() => controls.manage({ type: 'create' })}>
        Новая рабочая область
      </button>}
    </div>
    <footer className="bar gap-1 border-t px-4">
      <Button variant="ghost" className={cn('min-w-0 flex-1 justify-start gap-2.5 px-2 text-nav', settingsActive && 'text-active')}
        aria-current={settingsActive ? 'page' : undefined} onClick={settings}>
        <Settings />Настройки<McpBadge />
      </Button>
      <ThemeMenu />
      <IconButton title="Выйти" onClick={logout}><LogOut /></IconButton>
    </footer>
  </nav>

  return <>
    {mobile ? <Dialog.Root open={open} onOpenChange={next => { if (!next) close() }}>
      <Dialog.Portal>
        <Dialog.Overlay className="fixed inset-0 z-10 bg-slate-950/45 backdrop-blur-xs" />
        <Dialog.Content className="nav-drawer fixed inset-y-0 left-0 z-20 w-[323px] max-w-[92vw]" aria-describedby={undefined}>
          <Dialog.Title className="sr-only">Меню Harness</Dialog.Title>{nav}
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root> : open && <ResizablePane side="left">{nav}</ResizablePane>}
    {search && <ChatSearch close={() => find(false)} chats={chats ?? []} select={select} areas={areas} />}
  </>
}
