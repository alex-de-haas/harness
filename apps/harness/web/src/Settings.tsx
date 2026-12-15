import { useState } from 'react'
import { ChevronLeft, ChevronRight, Plus, Save, Trash2, UserRound } from 'lucide-react'
import { toast } from 'sonner'
import { api } from './api'
import { useAction, useData } from './data'
import { asSelection, initialTarget, settingsOf } from './model'
import type { Catalog, Profile, ProfileData, Settings } from './model'
import { TargetFields } from './Selection'
import { Button, Loading, Modal, Retry } from './ui'

function Global({ initial }: { initial: Settings }) {
  const [limit, setLimit] = useState(String(initial.maxRuns))
  const [instructions, setInstructions] = useState(initial.instructions)
  const { run, busy } = useAction()
  return <form className="fields" onSubmit={event => {
    event.preventDefault()
    void run(async () => {
      await api('settings', 'PUT', { maxRuns: Number(limit), instructions })
      toast.success('Настройки сохранены')
    })
  }}>
    <label className="flex-row! items-center justify-between!">Одновременные запуски
      <input className="max-w-22" type="number" min={1} max={64} required value={limit}
        onChange={event => setLimit(event.target.value)} />
    </label>
    <label>Общие инструкции для агентов
      <textarea rows={4} value={instructions} placeholder="Применяются ко всем профилям и чатам"
        onChange={event => setInstructions(event.target.value)} />
    </label>
    <Button className="self-end" type="submit" disabled={busy}><Save />Сохранить</Button>
  </form>
}

function EditProfile({ catalog, profile, back, refresh }: {
  catalog: Catalog; profile?: Profile; back: () => void; refresh: () => void
}) {
  const [name, rename] = useState(profile?.name ?? '')
  const [instructions, setInstructions] = useState(profile?.instructions ?? '')
  const [mcpLaunch, allow] = useState(profile?.mcpLaunch ?? false)
  const [target, change] = useState(profile ? { ...asSelection(profile), profileId: null } : initialTarget(catalog.connections))
  const [confirm, ask] = useState(false)
  const { run, busy } = useAction()
  const path = profile ? 'profiles/' + encodeURIComponent(profile.id) : 'profiles'
  const finish = () => { refresh(); back() }
  if (confirm) return <div className="space-y-4">
    <p>Удалить профиль «{profile?.name}»?</p>
    <div className="flex justify-end gap-2">
      <Button variant="outline" onClick={() => ask(false)}>Отмена</Button>
      <Button variant="destructive" disabled={busy} onClick={() => run(async () => {
        await api(path, 'DELETE')
        finish()
      })}>Удалить</Button>
    </div>
  </div>
  return <form className="fields" onSubmit={event => {
    event.preventDefault()
    const { connectionId, model, effort } = target
    const data: ProfileData = { name: name.trim(), connectionId, model, effort, instructions, mcpLaunch }
    void run(async () => {
      await api(path, profile ? 'PUT' : 'POST', data)
      finish()
    })
  }}>
    <Button className="self-start" size="sm" variant="ghost" onClick={back}><ChevronLeft />Все профили</Button>
    <label>Название профиля<input required value={name} onChange={e => rename(e.target.value)} /></label>
    <TargetFields catalog={catalog} value={target} change={change} />
    <label>Инструкции профиля<textarea rows={4} value={instructions} onChange={e => setInstructions(e.target.value)} /></label>
    <label className="flex-row! items-center">
      <input type="checkbox" checked={mcpLaunch} onChange={e => allow(e.target.checked)} />
      Разрешить агентам запускать этот профиль через MCP
    </label>
    <div className="flex justify-between gap-2">
      {profile && <Button variant="ghost" className="text-danger" disabled={busy} onClick={() => ask(true)}>
        <Trash2 />Удалить
      </Button>}
      <Button className="ml-auto" type="submit" disabled={busy || !name.trim() || !settingsOf(catalog, target).valid}>
        <Save />Сохранить
      </Button>
    </div>
  </form>
}

export function Preferences({ catalog, refresh, close }: { catalog: Catalog; refresh: () => void; close: () => void }) {
  const [editing, edit] = useState<Profile | 'new' | null>(null)
  const settings = useData<Settings>('settings')
  return <Modal title={editing ? 'Профиль агента' : 'Настройки'} close={close}>
    {editing ? <EditProfile catalog={catalog} profile={editing === 'new' ? undefined : editing}
      back={() => edit(null)} refresh={refresh} /> : <>
      <div className="mb-4 border-b pb-4">
        <div className="mb-2 flex items-center justify-between gap-2">
          <h2 className="font-semibold">Профили агентов</h2>
          <Button size="sm" variant="outline" onClick={() => edit('new')}><Plus />Создать</Button>
        </div>
        {!catalog.profiles.length && <p className="text-muted">Новые чаты открываются без профиля.</p>}
        {catalog.profiles.map(p => <button key={p.id} onClick={() => edit(p)}
          className="flex w-full items-center gap-3 rounded-lg px-2 py-2 text-left hover:bg-soft">
          <UserRound /><span className="min-w-0 flex-1 truncate">{p.name}
            <small className="block truncate text-muted">{settingsOf(catalog, asSelection(p)).label}</small>
          </span><ChevronRight />
        </button>)}
      </div>
      {settings.data ? <Global initial={settings.data} /> : settings.error
        ? <Retry error={settings.error} refresh={settings.refresh} /> : <Loading />}
    </>}
  </Modal>
}
