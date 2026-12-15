import { lazy, Suspense, useEffect, useRef, useState } from 'react'
import { ChartNoAxesColumn, ChevronRight, FolderGit2, MessageSquare, PanelLeft, PanelRight, Trash2 } from 'lucide-react'
import { Pins } from './Links'
import { api, forget, HttpError, login, read, save } from './api'
import { useAction, useData } from './data'
import { route } from './model'
import type { Chat, Connection, History, Profile } from './model'
import { Button, IconButton, Loading, Logo, Modal, Retry, cn } from './ui'
import { Sidebar, type ChatAction } from './Sidebar'
import { LiveTimeline } from './LiveTimeline'
import { Composer, draftKey } from './Composer'
import { useShellReadiness } from './shell'
import { ManageArea, stopChat, type AreaAction, type AreaControls } from './WorkspaceActions'
import { workspacePath, type Workspace } from './workspaces'

const Preferences = lazy(async () => ({ default: (await import('./Settings')).Preferences }))
const WorkspacePanel = lazy(async () => ({ default: (await import('./WorkspacePanel')).WorkspacePanel }))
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
        : <label>Название<input required value={name} onChange={event => rename(event.target.value)} /></label>}
      <div className="flex flex-wrap justify-end gap-2">
        <Button variant="outline" onClick={close} disabled={busy}>Отмена</Button>
        <Button type="submit" variant={remove ? 'destructive' : 'primary'} disabled={busy || (!remove && !name.trim())}>
          {remove && <Trash2 />}{stop ? (busy ? 'Остановка…' : 'Остановить и удалить') : remove ? 'Удалить' : 'Сохранить'}
        </Button>
      </div>
    </form>
  </Modal>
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

function initialView() {
  const url = new URL(location.href)
  const current = route(url)
  const workspace = url.searchParams.get('workspace') ?? ''
  return {
    ...current,
    area: !current.chat && /^[\w-]+$/.test(workspace) ? workspace : '',
    panel: url.searchParams.get('panel') === 'area',
    pulls: !current.draft && url.searchParams.get('screen') === 'pulls',
    diagnostics: !current.draft && !!(current.chat || workspace) && url.searchParams.get('screen') === 'diagnostics',
  }
}

function Harness({ user, logout, dark, toggle }: { user: string; logout: () => void; dark: boolean; toggle: () => void }) {
  const [view, setView] = useState(initialView)
  const mobile = useNarrow(760) || view.compact
  const overlay = useNarrow(1199) || view.compact
  const [collapsed, collapse] = useState(false)
  const [drawer, showDrawer] = useState(false)
  const [settings, configure] = useState(false)
  const [action, manage] = useState<ChatAction | null>(null)
  const [areaAction, manageArea] = useState<AreaAction | null>(null)
  const [openCount, setOpenCount] = useState<number>()
  const mutation = useAction()
  const open = mobile ? drawer : !collapsed
  const chats = useData<{ chats: Chat[]; workspaces?: Workspace[] }>('chats', 6000)
  const list = chats.data?.chats
  const areas = chats.data?.workspaces ?? []
  const path = view.chat ? 'chats/' + encodeURIComponent(view.chat) : ''
  const active = list?.find(c => c.id === view.chat)
  const history = useData<History>(path || null, active && ['running', 'queued'].includes(active.status) ? 1400 : 5500)
  const areaId = active?.workspaceId || history.data?.chat.workspaceId || view.area
  const area = areas.find(item => item.id === areaId)
  const connections = useData<{ connections: Connection[] }>('connections')
  const profiles = useData<{ profiles: Profile[] }>('profiles')
  const catalog = { connections: connections.data?.connections ?? [], profiles: profiles.data?.profiles ?? [] }
  const current = useRef(view)
  current.current = view

  function select(chat: string, area = '', panel = false, draft = '') {
    showDrawer(false)
    configure(false)
    setView(previous => ({ ...previous, chat, area, panel, pulls: false, diagnostics: false, draft }))
  }
  const inspect = () => setView(old => ({ ...old, diagnostics: true, pulls: false }))
  const followLink = (chat: string, draft = '') => {
    chats.refresh()
    select(chat, '', false, draft)
  }

  useEffect(() => {
    const url = new URL(location.href)
    const params = {
      chat: view.chat, workspace: view.chat ? '' : view.area, panel: view.panel ? 'area' : '',
      screen: view.pulls ? 'pulls' : view.diagnostics ? 'diagnostics' : '',
    }
    for (const [key, value] of Object.entries(params)) {
      if (value) url.searchParams.set(key, value)
      else url.searchParams.delete(key)
    }
    url.searchParams.delete('draft')
    url.hash = ''
    window.history.replaceState(null, '', url)
  }, [view])

  const controls: AreaControls = {
    open: id => {
      const chat = id === areaId ? view.chat : list?.find(chat => chat.workspaceId === id)?.id
      select(chat ?? '', id, true)
    },
    start: id => select('', id),
    manage: manageArea,
    update: (area, patch) => mutation.run(async () => {
      await api(workspacePath(area.id), 'PATCH', patch)
      chats.refresh()
    }),
  }
  const togglePanel = () => setView(old => ({ ...old, panel: !old.panel }))

  const openSettings = () => { showDrawer(false); configure(true) }
  const refresh = (newId?: string) => {
    chats.refresh()
    const latest = current.current
    if (latest.chat !== view.chat || latest.area !== view.area || latest.pulls || latest.diagnostics) return
    if (newId) select(newId, areaId, latest.panel)
    else history.refresh()
  }
  const error = history.error || connections.error || profiles.error
  const waiting = view.chat ? !history.data : !connections.data || !profiles.data
  const missing = !view.chat && !!view.area && !area
  useShellReadiness(user, waiting ? null : view.chat, view.compact)

  return <div className="flex h-dvh overflow-hidden">
    <Sidebar chats={list} error={chats.error} refresh={chats.refresh} current={view.chat} manage={manage}
      areas={areas} controls={controls} currentArea={areaId} pulls={view.pulls} openCount={openCount}
      showPulls={() => { showDrawer(false); setView(old => ({ ...old, pulls: true, diagnostics: false })) }}
      mobile={mobile} open={open} close={() => mobile ? showDrawer(false) : collapse(true)}
      select={select} settings={openSettings} logout={logout} dark={dark} toggle={toggle} />
    <main className="flex min-w-0 flex-1 flex-col">
      <header className="bar gap-3 border-b px-4 sm:px-6">
        {!open && <IconButton title="Открыть меню" onClick={() => mobile ? showDrawer(true) : collapse(false)}><PanelLeft /></IconButton>}
        {view.pulls || view.diagnostics ? <>
          <h1 className="min-w-0 flex-1 truncate text-base font-semibold">{view.pulls ? 'Pull requests' : 'Диагностика'}</h1>
          <Button size="sm" variant="ghost" onClick={() => setView(old => ({ ...old, pulls: false, diagnostics: false }))}>
            <MessageSquare />Вернуться в чат
          </Button>
        </> : <>
          {area && !mobile && <button className="flex min-w-0 max-w-[42%] items-center gap-2 text-muted hover:text-ink"
            onClick={togglePanel}><FolderGit2 /><span className="truncate">{area.title}</span><ChevronRight className="size-3" /></button>}
          <h1 className="min-w-0 flex-1 truncate text-base font-semibold">
            {history.data?.chat.title || active?.title || (view.chat ? 'Чат' : 'Новый чат')}
          </h1>
          {(view.chat || area) && <IconButton title="Диагностика" onClick={inspect}><ChartNoAxesColumn /></IconButton>}
          {history.data && <Pins key={view.chat} history={history.data} refresh={refresh} />}
          {area && <IconButton title="Рабочая область" aria-expanded={view.panel} onClick={togglePanel}
            className={cn(view.panel && 'bg-selected text-active')}><PanelRight /></IconButton>}
        </>}
      </header>
      {view.diagnostics ? <Suspense fallback={<Loading />}>
        <Diagnostics key={view.chat || areaId} chatId={view.chat || undefined} workspaceId={areaId || undefined} onChat={followLink} />
      </Suspense> : view.pulls ? <Suspense fallback={<Loading />}>
        <PullRequests areas={areas} open={controls.open} onCount={setOpenCount} />
      </Suspense> :
        <div className="flex min-h-0 flex-1">
          <section className="flex min-w-0 flex-1 flex-col">
            {error && <Retry error={error} refresh={() => { history.refresh(); profiles.refresh(); connections.refresh() }} />}
            {missing ? chats.error ? <Retry error={chats.error} refresh={chats.refresh} /> : !chats.data ? <Loading /> :
              <Retry error={new Error('Рабочая область недоступна.')} refresh={chats.refresh} /> :
              waiting ? !error && <Loading /> : <>
                <LiveTimeline key={'history-' + view.chat} catalog={catalog} path={path} history={history.data} refresh={refresh}
                  select={followLink} inspect={inspect} />
                {area?.completed || area?.deleteRequestId ?
                  <div className="column mb-3 flex items-center justify-between gap-2 rounded-xl border bg-panel p-3 text-muted">
                    {area.deleteRequestId ? 'Область удаляется' : 'Область завершена'}
                    <Button size="sm" variant="outline" onClick={() => area.deleteRequestId
                      ? controls.manage({ type: 'delete', area }) : controls.update(area, { completed: false })}>
                      {area.deleteRequestId ? 'Продолжить удаление' : 'Открыть заново'}
                    </Button>
                  </div> :
                  <Composer key={'composer-' + view.chat} user={user} workspaceId={areaId || undefined}
                    catalog={catalog} incoming={view.draft} inspect={inspect}
                    consume={() => setView(current => ({ ...current, draft: '' }))}
                    refreshCatalog={() => { profiles.refresh(); connections.refresh() }}
                    history={history.data} openSettings={openSettings} completed={refresh} />}
              </>}
          </section>
          {view.panel && area && <Suspense fallback={<Loading />}>
            <WorkspacePanel key={area.id} area={area} controls={controls}
              overlay={overlay} close={togglePanel} changed={chats.refresh} />
          </Suspense>}
        </div>}
    </main>
    {settings && <Suspense fallback={<Loading />}>
      <Preferences catalog={catalog} refresh={profiles.refresh} close={() => configure(false)} />
    </Suspense>}
    {action && <ManageChat action={action} close={() => manage(null)} done={deleted => {
      manage(null)
      if (deleted) save(draftKey(user, deleted), null)
      if (deleted === current.current.chat) select('', areaId, !!areaId)
      refresh()
    }} />}
    {areaAction && <ManageArea action={areaAction} chats={list ?? []} areas={areas} close={() => manageArea(null)}
      done={(id, chat) => {
        manageArea(null)
        if (id) select(chat ?? '', id, true)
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
}

type Identity = { active: boolean; appId: string; userId: string; hostRole: string }

export function App() {
  const [dark, setDark] = useState(() => read('theme') === 'dark')
  const [user, identify] = useState<string | null>()
  const [problem, setProblem] = useState('')
  const { run, busy } = useAction()
  useEffect(() => { document.documentElement.classList.toggle('dark', dark) }, [dark])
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
  if (user) return <Harness user={user} dark={dark} toggle={() => {
    save('theme', dark ? 'light' : 'dark')
    setDark(!dark)
  }} logout={() => run(async () => {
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
