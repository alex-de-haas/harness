import { lazy, Suspense, useCallback, useEffect, useRef, useState } from 'react'
import { toast } from 'sonner'
import { ArrowLeft, ChartNoAxesColumn, ChevronRight, FolderGit2, Maximize2, Menu, MessageSquare, PanelLeft, PanelRight, Pin, Trash2 } from 'lucide-react'
import { Attention, DraftAnswers, useAnswers } from './Decisions'
import { Pins } from './Links'
import { api, forget, HttpError, login, save } from './api'
import { useAction, useData } from './data'
import { route } from './model'
import type { Connection, History, Profile } from './model'
import { useSidebar } from './useSidebar'
import { Input } from './controls'
import { type Appearance, Button, Directory, IconButton, Loading, Logo, Modal, Retry, cn } from './ui'
import { Sidebar, type ChatAction } from './Sidebar'
import { LiveTimeline } from './LiveTimeline'
import { McpCatalog } from './McpCatalog'
import { Composer, draftKey } from './Composer'
import { useShellReadiness } from './shell'
import { ManageArea, stopChat, type AreaAction, type AreaControls } from './WorkspaceActions'
import { workspacePath, type Workspace } from './workspaces'

const Preferences = lazy(async () => ({ default: (await import('./Settings')).Preferences }))
const WorkspacePanel = lazy(async () => ({ default: (await import('./WorkspacePanel')).WorkspacePanel }))
const Inspector = lazy(async () => ({ default: (await import('./WorkspacePanel')).ResizableInspector }))
const PullRequests = lazy(async () => ({ default: (await import('./PullRequests')).PullRequests }))
const Diagnostics = lazy(async () => ({ default: (await import('./Diagnostics')).Diagnostics }))

function ManageChat({ action, close, done }: {
  action: ChatAction; close: () => void; done: (deleted?: string) => void
}) {
  const { chat, type } = action
  const [name, rename] = useState(chat.title)
  const { run, busy } = useAction()
  const remove = type === 'delete'
  const stop = remove && chat.status === 'running'
  return <Modal title={remove ? 'Удалить чат?' : 'Переименовать чат'} close={() => { if (!busy) close() }}>
    <form className="fields" onSubmit={event => {
      event.preventDefault()
      void run(async () => {
        const path = 'chats/' + encodeURIComponent(chat.id)
        if (stop) await stopChat(path)
        await api(path, remove ? 'DELETE' : 'PATCH',
          remove ? undefined : { title: name.trim() })
        done(remove ? chat.id : undefined)
      })
    }}>
      {remove ? <p>Чат «{chat.title}», его история, файлы и очередь будут удалены.
        {chat.status === 'running' && ' Работа агента будет остановлена.'} Отменить удаление нельзя.</p>
        : <label>Название<Input required value={name} onChange={event => rename(event.target.value)} /></label>}
      <div className="flex flex-wrap justify-end gap-2">
        <Button variant="outline" onClick={close} disabled={busy}>Отмена</Button>
        <Button type="submit" variant={remove ? 'destructive' : 'primary'} disabled={busy || (!remove && !name.trim())}>
          {remove && <Trash2 />}{stop ? (busy ? 'Остановка…' : 'Остановить и удалить') : remove ? 'Удалить' : 'Сохранить'}
        </Button>
      </div>
    </form>
  </Modal>
}

function useMobileViewport(mobile: boolean) {
  const frame = useRef<HTMLDivElement>(null)
  useEffect(() => {
    const node = frame.current
    const viewport = window.visualViewport
    if (!mobile || !node || !viewport) return

    // Safari can pan the document to reveal the input and keep that scroll
    // after dismissal. Only the inner panes should scroll at normal zoom.
    const sync = () => {
      if (viewport.scale !== 1 || !viewport.height) {
        node.style.height = node.style.top = ''
        return
      }
      node.style.height = viewport.height + 'px'
      node.style.top = Math.max(0, viewport.offsetTop) + 'px'
      if (window.scrollY && viewport.height >= document.documentElement.clientHeight - 1) {
        window.scrollTo(0, 0)
      }
    }
    let pending = 0
    const schedule = () => {
      cancelAnimationFrame(pending)
      pending = requestAnimationFrame(sync)
    }
    sync()
    viewport.addEventListener('resize', schedule)
    viewport.addEventListener('scroll', schedule)
    window.addEventListener('scroll', schedule)
    window.addEventListener('resize', schedule)
    document.addEventListener('focusout', schedule)
    return () => {
      cancelAnimationFrame(pending)
      viewport.removeEventListener('resize', schedule)
      viewport.removeEventListener('scroll', schedule)
      window.removeEventListener('scroll', schedule)
      window.removeEventListener('resize', schedule)
      document.removeEventListener('focusout', schedule)
      node.style.height = node.style.top = ''
    }
  }, [mobile])
  return frame
}

function useNarrow(max: number) {
  const query = '(max-width: ' + max + 'px)'
  const [mobile, setMobile] = useState(() => matchMedia(query).matches)
  useEffect(() => {
    const media = matchMedia(query)
    const update = () => setMobile(media.matches)
    update()
    media.addEventListener('change', update)
    return () => media.removeEventListener('change', update)
  }, [query])
  return mobile
}

const pages = { pulls: 'Pull requests', profiles: 'Настройки', attention: 'Требует внимания', diagnostics: 'Диагностика' }
type Page = keyof typeof pages | ''
type Panel = 'area' | 'pins' | ''
type SelectOptions = { area?: string; panel?: Panel; draft?: string; message?: string; analysis?: boolean }

function initialView() {
  const url = new URL(location.href)
  const current = route(url)
  const workspace = url.searchParams.get('workspace') ?? ''
  const page = url.searchParams.get('screen') || ''
  const panel = url.searchParams.get('panel')
  const screen: Page = !current.draft && Object.hasOwn(pages, page) &&
    (page !== 'diagnostics' || current.chat || workspace) ? page as Page : ''
  return {
    ...current, screen, analysis: false,
    section: screen === 'profiles' ? url.searchParams.get('section') ?? '' : '',
    area: !current.chat && /^[\w-]+$/.test(workspace) ? workspace : '',
    panel: (panel === 'pins' && current.chat || panel === 'area' ? panel : undefined) as Panel | undefined,
  }
}

function Harness({ user, logout }: { user: string; logout: () => void }) {
  const [view, setView] = useState(initialView)
  const mobile = useNarrow(900) || view.compact
  const frame = useMobileViewport(mobile)
  const overlay = useNarrow(1190) || view.compact
  const [collapsed, collapse] = useState(false)
  const [drawer, showDrawer] = useState(false)
  const [anchor, jump] = useState('')
  const { screen } = view
  const [action, manage] = useState<ChatAction | null>(null)
  const [areaAction, manageArea] = useState<AreaAction | null>(null)
  const [changingArea, setChangingArea] = useState('')
  const [openCount, setOpenCount] = useState<number>()
  const mutation = useAction()
  const open = mobile ? drawer : !collapsed
  const chats = useSidebar()
  const list = chats.data?.chats
  const areas = chats.data?.workspaces ?? []
  const path = view.chat ? 'chats/' + encodeURIComponent(view.chat) : ''
  const active = list?.find(c => c.id === view.chat)
  const following = useRef(false)
  const fast = active && ['running', 'queued'].includes(active.status)
  const historyDelay = useCallback(() => fast && !following.current ? 1400 : 5500, [fast])
  const history = useData<History>(path || null, historyDelay)
  const answers = useAnswers(history.data, history.started)
  const areaId = active?.workspaceId || history.data?.chat.workspaceId || view.area
  const area = areas.find(item => item.id === areaId)
  // An explicit choice (including closing the panel) lasts until the next selection.
  const panel = view.panel ?? (area && !overlay ? 'area' : '')
  const connections = useData<{ connections: Connection[] }>('connections')
  const appearance = useData<Appearance>('appearance')
  const profiles = useData<{ profiles: Profile[] }>('profiles')
  const catalog = { connections: connections.data?.connections ?? [], profiles: profiles.data?.profiles ?? [] }
  const current = useRef(view)
  current.current = view

  function select(chat: string, { area = '', panel, draft = '', message = '', analysis = false }: SelectOptions = {}) {
    showDrawer(false)
    jump(message)
    setView(previous => ({ ...previous, chat, area, panel, screen: '', section: '', draft, analysis }))
  }
  function visit(screen: Page, section = '') {
    showDrawer(false)
    setView(previous => ({ ...previous, screen, section }))
  }
  const inspect = () => visit('diagnostics')
  const expand = () => mutation.run(async () => {
    if (window.self !== window.top) {
      await document.documentElement.requestFullscreen()
      return
    }
    // Keep the draft and the same authenticated document while expanding.
    const url = new URL(location.href)
    url.pathname = '/'
    window.history.replaceState(null, '', url)
    setView(previous => ({ ...previous, compact: false }))
  })
  const followLink = (chat: string, draft = '') => {
    chats.refresh()
    select(chat, { draft })
  }

  useEffect(() => {
    const url = new URL(location.href)
    const params = {
      chat: view.chat, workspace: view.chat ? '' : view.area, panel: view.panel,
      screen, section: view.section,
    }
    for (const [key, value] of Object.entries(params)) {
      if (value) url.searchParams.set(key, value)
      else url.searchParams.delete(key)
    }
    url.searchParams.delete('draft')
    url.hash = ''
    window.history.replaceState(null, '', url)
  }, [view, screen])

  const controls: AreaControls = {
    open: id => {
      const chat = id === areaId ? view.chat : list?.find(chat => chat.workspaceId === id)?.id
      select(chat ?? '', { area: id, panel: 'area' })
    },
    start: id => select('', { area: id }),
    manage: manageArea,
    update: (area, patch) => mutation.run(async () => {
      const notice = area.coreId && patch.completed !== undefined
        ? toast.loading(patch.completed ? 'Завершаем рабочую область…' : 'Открываем рабочую область…', { description: area.title })
        : undefined
      if (notice !== undefined) setChangingArea(area.id)
      try {
        const result = await api<{ workspace?: Workspace }>(workspacePath(area.id), 'PATCH', patch,
          notice !== undefined ? AbortSignal.timeout(200_000) : undefined)
        if (result?.workspace) chats.applyWorkspace(result.workspace)
      } catch (error) {
        if (notice !== undefined) toast.dismiss(notice)
        if (patch.completed !== undefined) {
          // A lost browser response can still be a committed operation.
          const snapshot = await api<{ workspaces: Workspace[] }>('chats').catch(() => undefined)
          const current = snapshot?.workspaces?.find(row => row.id === area.id)
          if (current) chats.applyWorkspace(current)
          if (current?.completed === patch.completed && !current.pendingWorkflow) return
        }
        throw error
      } finally {
        if (notice !== undefined) setChangingArea('')
      }
      if (notice !== undefined) toast.success(patch.completed ? 'Рабочая область завершена' : 'Рабочая область открыта',
        { id: notice, description: area.title })
      chats.refresh()
    }),
  }
  const togglePanel = (next: Panel) => setView(old => ({ ...old, panel: panel === next ? '' : next }))
  const pinCount = history.data?.messages.filter(m => m.pinned).length ?? 0
  const pinTitle = 'Закреплённые сообщения · ' + pinCount

  const openSettings = (section = '') => {
    // A profile may have been created by the current chat.
    profiles.refresh()
    visit('profiles', section)
  }
  const refresh = (newId?: string) => {
    chats.refresh()
    const latest = current.current
    if (latest.chat !== view.chat || latest.area !== view.area || latest.screen) return
    if (newId) select(newId, { area: areaId, panel: latest.panel })
    else history.refresh()
  }
  const error = history.error || connections.error || profiles.error
  const waiting = view.chat ? !history.data : !connections.data || !profiles.data
  const missing = !view.chat && !!view.area && !area
  useShellReadiness(user, waiting ? null : view.chat, view.compact)

  return <Directory value={appearance.data}><DraftAnswers value={answers}>
    <McpCatalog user={user} open={() => openSettings('mcp-new')}>
    <div ref={frame} className={`flex h-dvh overflow-hidden ${mobile ? 'fixed inset-x-0 top-0' : ''}`}>
    <Sidebar chats={list} error={chats.error} refresh={chats.refresh} current={view.chat} manage={manage}
      areas={areas} controls={controls} currentArea={areaId} pulls={screen === 'pulls'} openCount={openCount}
      showPulls={() => visit('pulls')} attention={screen === 'attention'} showAttention={() => visit('attention')}
      settingsActive={screen === 'profiles'}
      mobile={mobile} open={open} close={() => mobile ? showDrawer(false) : collapse(true)}
      select={(chat, message) => select(chat, { message })} settings={() => openSettings()}
      logout={logout} />
    <main className="flex min-w-0 flex-1 flex-col">
      <header className="bar gap-2 border-b px-3 sm:px-5">
        {!open && <IconButton title="Открыть меню" onClick={() => mobile ? showDrawer(true) : collapse(false)}>
          {mobile ? <Menu /> : <PanelLeft />}
        </IconButton>}
        <div className="thread-title">
          {screen ? <>
            {screen === 'diagnostics' && !mobile && <IconButton title="Назад" onClick={() => visit('')}><ArrowLeft /></IconButton>}
            <h1>{pages[screen]}</h1>
            <Button size="sm" variant="ghost" aria-label="Вернуться в чат" title="Вернуться в чат" onClick={() => visit('')}>
              <MessageSquare /><span className="hidden sm:inline">Вернуться в чат</span>
            </Button>
          </> : <>
            {area && !mobile && <button className="crumb flex min-w-0 max-w-[42%] items-center gap-2 font-medium text-muted hover:text-ink"
              onClick={() => togglePanel('area')}><FolderGit2 /><span className="truncate">{area.title}</span><ChevronRight /></button>}
            <h1>{history.data?.chat.title || active?.title || (view.chat ? 'Чат' : 'Новый чат')}</h1>
            {view.compact && (window.self === window.top || document.fullscreenEnabled) &&
              <IconButton title="Развернуть в Harness" onClick={expand}><Maximize2 /></IconButton>}
            {(view.chat || area) && <IconButton title="Диагностика" onClick={inspect}><ChartNoAxesColumn /></IconButton>}
            {history.data && <Button title={pinTitle} aria-label={pinTitle} variant="ghost" size="sm"
              aria-expanded={panel === 'pins'} className={cn('px-1.5', panel === 'pins' && 'bg-selected text-active')}
              onClick={() => togglePanel('pins')}><Pin />{pinCount || null}</Button>}
            {area && <IconButton title="Рабочая область" aria-expanded={panel === 'area'} onClick={() => togglePanel('area')}
              className={cn(panel === 'area' && 'bg-selected text-active')}><PanelRight /></IconButton>}
          </>}
        </div>
      </header>
      {screen === 'profiles' ? <Suspense fallback={<Loading />}>
        <Preferences key={view.section} catalog={catalog} refresh={profiles.refresh} close={() => visit('')} section={view.section}
          running={list?.filter(chat => chat.status === 'running').length} refreshConnections={connections.refresh} />
      </Suspense> : screen === 'attention' ?
        <Attention chats={list} areas={areas} select={followLink} refresh={() => { chats.refresh(); history.refresh() }} /> :
      screen === 'diagnostics' ? <Suspense fallback={<Loading />}>
        <Diagnostics key={view.chat || areaId} chatId={view.chat || undefined} workspaceId={areaId || undefined}
          onChat={followLink} onAnalyze={view.chat && !active && !history.data ? undefined : draft =>
            select('', { area: area?.completed || area?.deleteRequestId ? '' : areaId, draft, analysis: true })} />
      </Suspense> : screen === 'pulls' ? <Suspense fallback={<Loading />}>
        <PullRequests areas={areas} open={controls.open} onCount={setOpenCount} />
      </Suspense> :
        <div className="flex min-h-0 flex-1">
          <section className="flex min-w-0 flex-1 flex-col">
            {error && <Retry error={error} refresh={() => { history.refresh(); profiles.refresh(); connections.refresh() }} />}
            {missing ? chats.error ? <Retry error={chats.error} refresh={chats.refresh} /> : !chats.data ? <Loading /> :
              <Retry error={new Error('Рабочая область недоступна.')} refresh={chats.refresh} /> :
              waiting ? !error && <Loading /> : <>
                <LiveTimeline key={'history-' + view.chat} catalog={catalog} path={path} history={history.data} refresh={refresh}
                  onFeed={connected => { following.current = connected }} reconcile={history.reconcile}
                  select={followLink} inspect={inspect} anchor={anchor} jump={jump} />
                {area?.pendingWorkflow && !area.deleteRequestId ?
                  <div role="status" className="column mb-3 flex flex-wrap items-center justify-between gap-2 rounded-xl border bg-panel p-3 text-muted">
                    {changingArea === area.id ? 'Ждём ответа Core…' : area.pendingWorkflow === 'complete'
                      ? 'Core пока не подтвердил завершение области.' : 'Core пока не подтвердил открытие области.'}
                    <Button size="sm" variant="outline" disabled={changingArea === area.id}
                      onClick={() => controls.update(area, { completed: area.pendingWorkflow === 'complete' })}>
                      Проверить и повторить
                    </Button>
                  </div> : area?.completed || area?.deleteRequestId ?
                  <div className="column mb-3 flex items-center justify-between gap-2 rounded-xl border bg-panel p-3 text-muted">
                    {area.deleteRequestId ? 'Область удаляется' : 'Область завершена'}
                    <Button size="sm" variant="outline" onClick={() => area.deleteRequestId
                      ? controls.manage({ type: 'delete', area }) : controls.update(area, { completed: false })}>
                      {area.deleteRequestId ? 'Продолжить удаление' : 'Открыть заново'}
                    </Button>
                  </div> :
                  <Composer key={'composer-' + view.chat} user={user} workspaceId={areaId || undefined}
                    catalog={catalog} incoming={view.draft} analysis={view.analysis} inspect={inspect}
                    consume={() => setView(current => ({ ...current, draft: '' }))}
                    refreshCatalog={() => { profiles.refresh(); connections.refresh() }}
                    history={history.data} openSettings={openSettings} completed={refresh} />}
              </>}
          </section>
          {panel === 'pins' && history.data && <Suspense fallback={<Loading />}>
            <Inspector label={pinTitle} overlay={overlay} close={() => togglePanel('')}>
              <Pins history={history.data} refresh={refresh} close={() => togglePanel('')} overlay={overlay} jump={jump} />
            </Inspector>
          </Suspense>}
          {panel === 'area' && area && <Suspense fallback={<Loading />}>
            <WorkspacePanel key={area.id} area={area} controls={controls}
              openChat={id => select(id, { area: area.id })}
              overlay={overlay} close={() => togglePanel('')} changed={chats.refresh} />
          </Suspense>}
        </div>}
    </main>
    {action && <ManageChat action={action} close={() => manage(null)} done={deleted => {
      manage(null)
      if (deleted) save(draftKey(user, deleted), null)
      if (deleted === current.current.chat) select('', { area: areaId, panel: areaId ? 'area' : '' })
      refresh()
    }} />}
    {areaAction && <ManageArea action={areaAction} chats={list ?? []} areas={areas} close={() => manageArea(null)}
      done={(id, chat) => {
        manageArea(null)
        if (id) select(chat ?? '', { area: id, panel: 'area' })
        refresh()
      }}
      deleted={area => {
        for (const chat of list ?? []) if (chat.workspaceId === area.id) save(draftKey(user, chat.id), null)
        save(draftKey(user, 'area:' + area.id), null)
        manageArea(null)
        if (areaId === area.id) select('')
        chats.refresh()
      }} />}
    </div>
    </McpCatalog>
  </DraftAnswers></Directory>
}

type Identity = { active: boolean; appId: string; userId: string; hostRole: string }

export function App() {
  const [user, identify] = useState<string | null>()
  const [problem, setProblem] = useState('')
  const { run, busy } = useAction()
  const verify = async () => {
    setProblem('')
    try {
      const me = await api<Identity>('auth/me')
      if (!me.active || me.appId !== 'haas.harness' || !me.userId || me.hostRole !== 'host.admin')
        throw new Error('Войдите с правами администратора.')
      identify(me.userId)
    } catch (error) {
      identify(null)
      if (!(error instanceof HttpError && error.status === 401)) setProblem((error as Error).message)
    }
  }
  useEffect(() => {
    void verify()
    const expire = (event: Event) => {
      identify(null)
      setProblem((event as CustomEvent).detail?.revoked ? 'Доступ к приложению отозван.' : '')
    }
    window.addEventListener('harness:expired', expire)
    return () => window.removeEventListener('harness:expired', expire)
  }, [])
  if (user === undefined) return <Loading />
  if (user) return <Harness user={user} logout={() => run(async () => {
    await api('auth/logout', 'POST')
    forget()
    identify(null)
  })} />
  return <main className="grid min-h-dvh place-items-center bg-panel px-5">
    <section className="flex w-full max-w-sm flex-col gap-5 rounded-2xl border bg-paper p-6 shadow-sm">
      <h1 className="flex items-center gap-3 text-xl font-semibold"><Logo />Harness</h1>
      <p className="text-muted">Войдите через Core с учётной записью администратора.</p>
      {problem && <Retry error={new Error(problem)} refresh={verify} />}
      <Button disabled={busy} onClick={() => run(async () => { await login(); await verify() })}>
        {busy ? 'Вход…' : 'Войти через Core'}
      </Button>
    </section>
  </main>
}
