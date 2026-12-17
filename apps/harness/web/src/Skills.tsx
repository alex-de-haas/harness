import { useState } from 'react'
import { ChevronDown, ChevronRight, Plus, RefreshCw, Trash2 } from 'lucide-react'
import { toast } from 'sonner'
import { api } from './api'
import { useAction, useData } from './data'
import { Checkbox, Input, Select } from './controls'
import { Button, IconButton, Loading, Retry, cn } from './ui'

type Entry = { name: string; description: string; path: string }
type Skill = Entry & {
  id: string; sourceKind: 'git' | 'core' | 'app'; coreVersion?: string; appId?: string
  repository?: string; ref?: string; commit?: string; introductionPath?: string | null
}
type Source = { repository: string; ref: string; path: string; connectionId?: string }
type Catalog = { skills: Skill[] }
type Discovery = { skills: Entry[]; commit: string }
type Update = { id: string; availableCommit?: string; removed: boolean; error?: string }
type Connection = { id: string; label: string; provider: string }

function platform(skill: Skill) {
  return skill.sourceKind === 'core' && skill.name === 'hosty-platform' && !!skill.introductionPath
}

function origin(skill: Skill) {
  if (skill.sourceKind === 'app') return skill.appId
  if (skill.sourceKind === 'core') return ['Core', skill.coreVersion].join(' ')
  return [skill.repository, skill.ref, skill.commit?.slice(0, 10)].join(' · ')
}

function filter(skills: Skill[], query: string) {
  return skills.filter(skill => [skill.name, skill.description, origin(skill)].join(' ').toLowerCase().includes(query.trim().toLowerCase()))
}

function Check({ entry, value, checked, onChange, required = false }: {
  entry: Entry; value: string; checked: boolean; onChange: () => void; required?: boolean
}) {
  return <label className={cn('flex flex-row! items-start gap-2.5! rounded-md p-2', !required && 'cursor-pointer hover:bg-soft')}>
    <Checkbox className="mt-1" disabled={required} checked={required || checked} value={value} onCheckedChange={onChange} />
    <span className="min-w-0 wrap-anywhere"><strong className="font-medium">{entry.name}</strong>
      {required && <span className="text-[13px] text-muted"> · Обязателен для всех агентов</span>}
      <span className="block text-[13px] font-normal text-muted">{entry.description}</span>
    </span>
  </label>
}

function toggle(items: string[], id: string) {
  return items.includes(id) ? items.filter(v => v !== id) : [...items, id]
}

export function useProfileSkills(saved: string[] = []) {
  const [open, show] = useState(false)
  const [picked, change] = useState(saved)
  const catalog = useData<Catalog>(open || saved.length ? 'skills' : null)
  // Only additional skills count towards the selection and session change warning.
  const required = catalog.data?.skills?.find(platform)?.id
  const optional = (items: string[]) => items.filter(id => id !== required)
  const ids = optional(picked)
  return { ...catalog, ids, change, open, show, changed: JSON.stringify(optional(saved)) !== JSON.stringify(ids) }
}

export function SkillPicker({ ids, change, open, show, data, error, refresh }: ReturnType<typeof useProfileSkills>) {
  const [query, search] = useState('')
  return <section className="space-y-2">
    <button className="flex w-full items-center justify-between font-medium" type="button" aria-expanded={open} onClick={() => show(!open)}>
      Дополнительные навыки · {ids.length} <ChevronDown className={cn(open && 'rotate-180')} />
    </button>
    {open && <>
      {error && <Retry error={error} refresh={refresh} />}
      {!data && !error && <Loading />}
      {data && <>
        <Input type="search" value={query} aria-label="Найти навык" placeholder="Найти навык" onChange={e => search(e.target.value)}
          onKeyDown={e => { if (e.key === 'Enter') e.preventDefault() }} />
        <div className="max-h-51 overflow-auto rounded-lg border bg-panel p-1">
          {ids.filter(id => !data.skills.some(s => s.id === id)).map(id => <Check key={id}
            entry={{ name: 'Недоступный навык', path: '', description: id }} value={id} checked onChange={() => change(toggle(ids, id))} />)}
          {filter(data.skills, query).map(skill => <Check key={skill.id} entry={skill} value={skill.id} required={platform(skill)}
            checked={ids.includes(skill.id)} onChange={() => change(toggle(ids, skill.id))} />)}
          <p className="hidden p-2 text-muted only:block">Навыков не найдено</p>
        </div>
      </>}
    </>}
  </section>
}

function Install({ back, done }: { back: () => void; done: () => void }) {
  const sources = useData<{ connections: Connection[] }>('skills/sources')
  const [source, setSource] = useState<Source>({ repository: '', ref: '', path: '' })
  const [discovery, found] = useState<Discovery>()
  const [paths, choose] = useState<string[]>([])
  const { busy, run } = useAction()
  const origin: Source = { ...source, repository: source.repository.trim(), ref: source.ref.trim() || 'HEAD', path: source.path.trim() }

  return <form className="fields" onSubmit={event => {
    event.preventDefault()
    void run(async () => {
      if (!discovery) {
        const items = await api<Discovery>('skills/discover', 'POST', origin, AbortSignal.timeout(90_000))
        found(items)
        return
      }
      await api('skills/install', 'POST', { source: origin, commit: discovery.commit, paths }, AbortSignal.timeout(90_000))
      toast.success('Навыки установлены. Выберите их в настройках профиля.')
      done()
    })
  }}>
    <h2>Добавить из Git</h2>
    {discovery ? <>
      <p className="text-muted wrap-anywhere">{origin.repository} · {discovery.commit.slice(0, 10)}</p>
      <div className="max-h-[42dvh] divide-y overflow-auto rounded-lg border p-1">
        {!discovery.skills.length && <p className="p-3 text-muted">В этой папке нет навыков.</p>}
        {discovery.skills.map(entry => <Check key={entry.path} entry={entry} value={entry.path}
          checked={paths.includes(entry.path)} onChange={() => choose(toggle(paths, entry.path))} />)}
      </div>
    </> : <>
      <label>Репозиторий<Input required value={source.repository} disabled={busy} placeholder="https://github.com/owner/repository"
        onChange={e => setSource({ ...source, repository: e.target.value })} /></label>
      <div className="pref-target">
        <label>Ветка или тег<Input value={source.ref} placeholder="HEAD" disabled={busy} onChange={e => setSource({ ...source, ref: e.target.value })} /></label>
        <label>Папка<Input value={source.path} placeholder="Корень репозитория" disabled={busy} onChange={e => setSource({ ...source, path: e.target.value })} /></label>
      </div>
      {sources.error && <p className="text-xs text-caution">Список подключений недоступен. Можно указать публичный репозиторий.</p>}
      {!!sources.data?.connections.length && <label>Подключение
        <Select value={source.connectionId ?? ''} disabled={busy}
          onValueChange={id => setSource({ ...source, connectionId: id || undefined })}
          options={[
            { value: '', label: 'Публичный репозиторий' },
            ...sources.data.connections.map(c => ({ value: c.id, label: c.label + ' · ' + c.provider })),
          ]} />
      </label>}
    </>}
    <div className="flex flex-wrap justify-end gap-2">
      <Button variant="ghost" disabled={busy} onClick={() => { if (discovery) { found(undefined); choose([]) } else back() }}>
        {discovery ? 'Назад' : 'Отмена'}
      </Button>
      <Button type="submit" disabled={busy || (discovery ? !paths.length : !source.repository.trim())}>
        {busy ? 'Подождите…' : discovery ? 'Установить · ' + paths.length : 'Найти навыки'}
      </Button>
    </div>
  </form>
}

function Details({ skill, close }: { skill: Skill; close: () => void }) {
  const { data, error, refresh } = useData<{ content: string }>('skills/' + skill.id + '/content')
  let text = ''
  if (data) {
    try {
      text = new TextDecoder('utf-8', { fatal: true }).decode(Uint8Array.from(atob(data.content), ch => ch.charCodeAt(0)))
    } catch { text = 'Не удалось прочитать SKILL.md' }
  }
  return <div className="space-y-4">
    <h2 className="wrap-anywhere">{skill.name} / SKILL.md</h2>
    <p className="text-muted wrap-anywhere">{skill.description}</p>
    {error ? <Retry error={error} refresh={refresh} /> : !data ? <Loading /> :
      <pre className="max-h-[52dvh] overflow-auto rounded-xl border bg-panel p-4 text-xs whitespace-pre-wrap wrap-anywhere">{text}</pre>}
    <Button variant="outline" onClick={close}>К списку навыков</Button>
  </div>
}

export function SkillLibrary() {
  const { data, error, refresh } = useData<Catalog>('skills')
  const [query, search] = useState('')
  const [installing, install] = useState(false)
  const [preview, show] = useState<Skill>()
  const [remove, confirm] = useState<Skill>()
  const [updates, setUpdates] = useState<Update[]>([])
  const { busy, run } = useAction()
  const gitIds = data?.skills.filter(s => s.sourceKind === 'git').map(s => s.id) ?? []
  const visible = filter(data?.skills ?? [], query)
  return <div className="space-y-4">
    {installing ? <Install back={() => install(false)} done={() => { install(false); refresh() }} /> :
      preview ? <Details skill={preview} close={() => show(undefined)} /> :
      remove ? <>
        <p>Удалить «{remove.name}» из общей библиотеки Core? Навык станет недоступен всем приложениям и профилям.</p>
        <div className="flex justify-end gap-2">
          <Button variant="outline" onClick={() => confirm(undefined)} disabled={busy}>Отмена</Button>
          <Button variant="destructive" disabled={busy} onClick={() => run(async () => {
            await api('skills/' + remove.id, 'DELETE')
            confirm(undefined)
            refresh()
            toast.success('Навык удалён')
          })}>Удалить</Button>
        </div>
      </> : <>
        <div className="pref-heading">
          <h2>Навыки</h2>
          <Button disabled={busy} onClick={() => install(true)}><Plus />Добавить</Button>
        </div>
        <p className="text-muted">Навык hosty-platform действует во всех чатах, даже без профиля. Остальные навыки выбираются в профиле.</p>
        <div className="flex flex-wrap items-center gap-2">
          <Input type="search" className="flex-1 basis-48" aria-label="Поиск навыков" value={query}
            placeholder="Название или источник" onChange={e => search(e.target.value)} />
          {gitIds.length > 0 && <Button size="sm" variant="outline" disabled={busy} onClick={() => run(async () => {
            const result = await api<{ skills: Update[] }>('skills/check-updates', 'POST', { skillIds: gitIds }, AbortSignal.timeout(90_000))
            setUpdates(result.skills)
          })}><RefreshCw />Проверить обновления</Button>}
        </div>
        {error && <Retry error={error} refresh={refresh} />}
        {!data && !error && <Loading />}
        {data && !visible.length && <p className="p-4 text-center text-muted">Навыков не найдено</p>}
        <div className="divide-y border-y empty:hidden">
          {visible.map(skill => {
            const update = updates.find(u => u.id === skill.id)
            return <article className="py-3.5 wrap-anywhere" key={skill.id}>
              <div className="flex items-center gap-2">
                <button className="group flex min-w-0 flex-1 items-center gap-2 text-left" aria-label={'Читать ' + skill.name} onClick={() => show(skill)}>
                  <span className="min-w-0 grow">
                    <strong className="font-medium group-hover:text-active">{skill.name}</strong>
                    <small className="line-clamp-2!" title={skill.description}>{skill.description}</small>
                    <small>{origin(skill)}{platform(skill) && ' · Обязателен для всех агентов'}</small>
                  </span>
                  <ChevronRight className="text-muted group-hover:text-active" />
                </button>
                {skill.sourceKind === 'git' && <IconButton className="hover:text-danger" title={'Удалить ' + skill.name}
                  disabled={busy} onClick={() => confirm(skill)}><Trash2 /></IconButton>}
              </div>
              {update && <div className="mt-1 text-xs">
                {update.error ? 'Не удалось проверить обновления' : update.removed ? 'Навык удалён в репозитории' :
                  update.availableCommit === skill.commit ? 'Последняя версия' :
                    <Button size="sm" variant="outline" disabled={busy} onClick={() => run(async () => {
                      const result = await api<{ skills: Update[] }>('skills/update', 'POST', { skillIds: [skill.id] }, AbortSignal.timeout(90_000))
                      if (!result.skills.length || result.skills[0].error) throw new Error('Не удалось обновить навык')
                      setUpdates(updates.filter(u => u.id !== skill.id))
                      refresh()
                      toast.success('Библиотека обновлена')
                    })}>Обновить до {update.availableCommit?.slice(0, 10)}</Button>}
              </div>}
            </article>
          })}
        </div>
      </>}
  </div>
}
