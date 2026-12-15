import { useEffect, useRef, useState } from 'react'
import { PanelLeft, Trash2 } from 'lucide-react'
import { api, forget, HttpError, login, read, save } from './api'
import { useAction, useData } from './data'
import { route } from './model'
import type { Chat, Connection, History, Profile } from './model'
import { Button, IconButton, Loading, Logo, Modal, Retry } from './ui'
import { Sidebar, type ChatAction } from './Sidebar'
import { Timeline } from './Timeline'
import { Composer, draftKey } from './Composer'
import { Preferences } from './Settings'
import { useShellReadiness } from './shell'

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
        if (stop) {
          await api(path + '/stop', 'POST')
          const end = Date.now() + 15_000
          while ((await api<History>(path)).chat.status === 'running') {
            if (Date.now() > end) throw new Error('Остановка ещё не подтверждена. Чат сохранён.')
            await new Promise(resolve => setTimeout(resolve, 750))
          }
        }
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

function useCompact(compact: boolean) {
  const [mobile, setMobile] = useState(() => matchMedia('(max-width: 760px)').matches)
  useEffect(() => {
    const media = matchMedia('(max-width: 760px)')
    const update = () => setMobile(media.matches)
    media.addEventListener('change', update)
    return () => media.removeEventListener('change', update)
  }, [])
  return compact || mobile
}

function Harness({ user, logout, dark, toggle }: { user: string; logout: () => void; dark: boolean; toggle: () => void }) {
  const [view, setView] = useState(() => route(new URL(location.href)))
  const mobile = useCompact(view.compact)
  const [collapsed, collapse] = useState(false)
  const [drawer, showDrawer] = useState(false)
  const [settings, configure] = useState(false)
  const [action, manage] = useState<ChatAction | null>(null)
  const open = mobile ? drawer : !collapsed
  const chats = useData<{ chats: Chat[] }>('chats', 6000)
  const list = chats.data?.chats
  const path = view.chat ? 'chats/' + encodeURIComponent(view.chat) : ''
  const active = list?.find(c => c.id === view.chat)
  const history = useData<History>(path || null, active && ['running', 'queued'].includes(active.status) ? 1400 : 5500)
  const connections = useData<{ connections: Connection[] }>('connections')
  const profiles = useData<{ profiles: Profile[] }>('profiles')
  const catalog = { connections: connections.data?.connections ?? [], profiles: profiles.data?.profiles ?? [] }
  const currentChat = useRef(view.chat)
  currentChat.current = view.chat

  function select(chat: string) {
    showDrawer(false)
    configure(false)
    setView(current => ({ ...current, chat, draft: '' }))
    const url = new URL(location.href)
    if (chat) url.searchParams.set('chat', chat)
    else url.searchParams.delete('chat')
    url.searchParams.delete('draft')
    url.hash = ''
    window.history.replaceState(null, '', url)
  }

  useEffect(() => {
    if (!view.draft) return
    const url = new URL(location.href)
    url.searchParams.delete('draft')
    url.hash = ''
    window.history.replaceState(null, '', url)
  }, [view.draft])

  const openSettings = () => { showDrawer(false); configure(true) }
  const refresh = (newId?: string) => {
    chats.refresh()
    if (currentChat.current !== view.chat) return
    if (newId) select(newId)
    else history.refresh()
  }
  const error = history.error || connections.error || profiles.error
  const waiting = view.chat ? !history.data : !connections.data || !profiles.data
  useShellReadiness(user, waiting ? null : view.chat, view.compact)

  return <div className="flex h-dvh overflow-hidden">
    <Sidebar chats={list} error={chats.error} refresh={chats.refresh} current={view.chat} manage={manage}
      mobile={mobile} open={open} close={() => mobile ? showDrawer(false) : collapse(true)}
      select={select} settings={openSettings} logout={logout} dark={dark} toggle={toggle} />
    <main className="flex min-w-0 flex-1 flex-col">
      <header className="bar gap-3 border-b px-4 sm:px-6">
        {!open && <IconButton title="Открыть меню" onClick={() => mobile ? showDrawer(true) : collapse(false)}><PanelLeft /></IconButton>}
        <h1 className="min-w-0 flex-1 truncate text-base font-semibold">
          {history.data?.chat.title || active?.title || (view.chat ? 'Чат' : 'Новый чат')}
        </h1>
      </header>
      {error && <Retry error={error} refresh={() => { history.refresh(); profiles.refresh(); connections.refresh() }} />}
      {waiting ? !error && <Loading /> : <>
        <Timeline key={'history-' + view.chat} catalog={catalog} path={path} history={history.data} refresh={refresh} />
        <Composer key={'composer-' + view.chat} user={user} catalog={catalog} incoming={view.draft}
          consume={() => setView(current => ({ ...current, draft: '' }))}
          refreshCatalog={() => { profiles.refresh(); connections.refresh() }}
          history={history.data} openSettings={openSettings} completed={refresh} />
      </>}
    </main>
    {settings && <Preferences catalog={catalog} refresh={profiles.refresh} close={() => configure(false)} />}
    {action && <ManageChat action={action} close={() => manage(null)} done={deleted => {
      manage(null)
      if (deleted) save(draftKey(user, deleted), null)
      if (deleted === currentChat.current) select('')
      refresh()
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
