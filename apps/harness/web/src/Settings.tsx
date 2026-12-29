import { useState } from 'react'
import { Blocks, BookOpen, ChartNoAxesColumn, Check, CodeXml, FileText, Headphones, Plus, ScanSearch, SlidersHorizontal, Trash2, Waypoints, Zap } from 'lucide-react'
import { toast } from 'sonner'
import { api, HttpError } from './api'
import { useAction, useData } from './data'
import { asSelection, initialTarget, settingsOf } from './model'
import type { Catalog, Profile, ProfileData, Settings } from './model'
import { TargetFields } from './Selection'
import { Checkbox, Input, Textarea } from './controls'
import { Button, IconButton, Loading, Modal, Retry } from './ui'
import { InputSettings } from './InputSettings'
import { SkillLibrary, SkillPicker, useProfileSkills } from './Skills'
import { McpSettings } from './McpSettings'
import { McpConnections } from './McpConnections'
import { McpBadge } from './McpCatalog'
import { DiagnosticSettings } from './DiagnosticSettings'
import './preferences.css'

function Global({ runs, running }: { runs: boolean; running?: number }) {
  const { data: initial, error, refresh } = useData<Settings>('settings')
  const [saved, remember] = useState<Settings>()
  const data = saved ?? initial
  const [limit, setLimit] = useState<string>()
  const [instructions, setInstructions] = useState<string>()
  const { run, busy } = useAction()
  if (error) return <Retry error={error} refresh={refresh} />
  if (!data) return <Loading />
  const maxRuns = Number(limit ?? data.maxRuns)
  const changed = runs ? maxRuns !== data.maxRuns : (instructions ?? data.instructions) !== data.instructions
  return <form className="fields" onSubmit={event => {
    event.preventDefault()
    void run(async () => {
      // The API stores these two sections together. Submit only the current
      // section's edits alongside the last saved value of the other section.
      const body = runs ? { ...data, maxRuns } : { ...data, instructions: instructions ?? data.instructions }
      await api('settings', 'PUT', body)
      toast.success(runs ? 'Лимит запусков сохранён' : 'Общие инструкции сохранены')
      remember(body)
    })
  }}>
    <div className="pref-heading">
      <h2>{runs ? 'Запуски агентов' : 'Общие инструкции'}</h2>
      <Button type="submit" disabled={busy || !changed}><Check />Сохранить</Button>
    </div>
    {runs ? <>
      <label>Одновременные запуски
        <Input type="number" min={1} max={64} required value={limit ?? data.maxRuns}
          onChange={event => setLimit(event.target.value)} />
      </label>
      {running != null && <div className="flex items-center justify-between gap-2 text-[13px] text-muted">
        <span>Сейчас работают {running} из {data.maxRuns}</span>
        <span className="flex w-45 max-w-[54%] gap-0.5" aria-hidden>
          {Array.from({ length: data.maxRuns }, (_, i) =>
            <i key={i} className={'h-1.75 flex-1 rounded-full ' + (i < running ? 'bg-active' : 'bg-line')} />)}
        </span>
      </div>}
      <p className="text-muted">Если все места заняты, сообщение останется в очереди чата и отправится, когда освободится место. Заявку можно отменить в очереди.</p>
      {running != null && maxRuns < running && <small>Агенты закончат текущую работу. Новые запуски подождут.</small>}
    </> : <>
      <p className="text-muted">Эти инструкции действуют во всех чатах. При запуске агента к ним добавляются инструкции выбранного профиля.</p>
      <label>Общие инструкции для агентов
        <Textarea rows={12} value={instructions ?? data.instructions} placeholder="Применяются ко всем профилям и чатам"
          onChange={event => setInstructions(event.target.value)} />
      </label>
    </>}
  </form>
}

type EditorProps = { catalog: Catalog; profile?: Profile; done: (id?: string) => void; refresh: () => void }

function EditProfile({ profile, done, ...props }: EditorProps) {
  // Follow refreshes until the first local edit. Keep the entire version that
  // the user saw, including skills and launch consent, while editing.
  const [base, pin] = useState<Profile>()
  const initial = base ?? profile
  const stale = initial?.revision !== profile?.revision
  return <>
    {stale && <div role="alert" className="mb-3 space-y-2">
      <p>Профиль изменился. Скопируйте нужные правки перед загрузкой новой версии. Она заменит черновик.</p>
      <Button variant="outline" onClick={() => pin(undefined)}>Загрузить новую версию</Button>
    </div>}
    <ProfileForm key={initial?.revision} {...props} profile={initial} stale={stale}
      onEdit={() => pin(initial)} done={id => { pin(undefined); done(id) }} />
  </>
}

function ProfileForm({ catalog, profile, done, refresh, stale, onEdit }: EditorProps & {
  stale: boolean; onEdit: () => void
}) {
  const [name, rename] = useState(profile?.name ?? '')
  const [description, describe] = useState(profile?.description ?? '')
  const [instructions, setInstructions] = useState(profile?.instructions ?? '')
  const [mcpLaunch, allow] = useState(profile?.mcpLaunch ?? false)
  const [mcpEdit, allowEdit] = useState(profile?.mcpEdit ?? false)
  const skills = useProfileSkills(profile?.skillIds)
  const [target, change] = useState(profile ? { ...asSelection(profile), profileId: null } : initialTarget(catalog.connections))
  const [confirm, ask] = useState(false)
  const { run, busy } = useAction()
  const path = profile ? 'profiles/' + encodeURIComponent(profile.id) : 'profiles'
  return <form className="fields" onSubmit={event => {
    event.preventDefault()
    if (stale) return
    const { connectionId, model, effort } = target
    const data: ProfileData = { name: name.trim(), connectionId, model, effort, instructions, mcpLaunch, mcpEdit }
    if (description) data.description = description
    // Keep an explicit legacy platform ID and its position on unrelated profile edits.
    const skillIds = skills.changed ? skills.ids : profile?.skillIds
    if (skillIds) data.skillIds = skillIds
    void run(async () => {
      const body = profile ? { ...data, expectedRevision: profile.revision } : data
      const result = await api<{ id?: string }>(path, profile ? 'PUT' : 'POST', body).catch(error => {
        if (error instanceof HttpError && error.status === 409) refresh()
        throw error
      })
      toast.success('Профиль сохранён')
      done(profile?.id ?? result?.id)
    })
  }}>
    <div className="pref-heading">
      <h2>{profile?.name || 'Новый профиль'}</h2>
      {profile && <IconButton title="Удалить профиль" aria-label="Удалить" className="hover:text-danger" disabled={busy || stale} onClick={() => ask(true)}>
        <Trash2 />
      </IconButton>}
      <Button type="submit" disabled={busy || stale || !name.trim() || !settingsOf(catalog, target).valid}>
        <Check />Сохранить
      </Button>
    </div>
    <label>Название профиля<Input required value={name} placeholder="Например, Ревьюер" onChange={e => { onEdit(); rename(e.target.value) }} /></label>
    <label>Описание профиля<Input maxLength={2000} value={description} onChange={e => { onEdit(); describe(e.target.value) }} /></label>
    <label className="flex-row! items-start gap-2.5! font-normal!">
      <Checkbox className="mt-1" checked={mcpEdit} onCheckedChange={checked => { onEdit(); allowEdit(checked === true) }}
        aria-label="Разрешить агентам читать и редактировать профиль через MCP" />
      <span>Разрешить агентам читать и редактировать профиль через MCP
        <small>Агенты смогут читать и менять инструкции, навыки и другие настройки. После правки агентом запуск через MCP нужно разрешить заново.</small>
      </span>
    </label>
    <label className="flex-row! items-start gap-2.5! font-normal!">
      <Checkbox className="mt-1" checked={mcpLaunch} onCheckedChange={checked => { onEdit(); allow(checked === true) }}
        aria-label="Разрешить агентам запускать этот профиль через MCP" />
      <span>Разрешить агентам запускать этот профиль через MCP
        <small>{mcpLaunch ? 'Доступен для делегирования и внешнего ассистента.' : 'Только ручной выбор.'}</small>
      </span>
    </label>
    <div className="pref-target"><TargetFields catalog={catalog} value={target} change={next => { onEdit(); change(next) }} /></div>
    <label>Инструкции профиля<Textarea rows={5} value={instructions} onChange={e => { onEdit(); setInstructions(e.target.value) }} /></label>
    <SkillPicker {...skills} change={ids => { onEdit(); skills.change(ids) }} />
    {profile && skills.changed &&
      <small>После смены навыков следующий запуск откроет новую сессию у провайдера с последним обменом сообщениями. История чата сохранится.</small>}
    {confirm && profile && !stale && <Modal title="Удалить профиль?" close={() => ask(false)}>
      <p className="wrap-anywhere">«{profile.name}» исчезнет из списка профилей и станет недоступен для новых запусков через MCP.</p>
      <p className="mt-2 text-[13px] text-muted">Текущие чаты и сообщения в очереди сохранят свои параметры.</p>
      <div className="mt-5 flex justify-end gap-2">
        <Button variant="ghost" onClick={() => ask(false)}>Отмена</Button>
        <Button variant="destructive" disabled={busy} onClick={() => run(async () => {
          await api(path, 'DELETE')
          ask(false)
          toast.success('Профиль удалён')
          done()
        })}><Trash2 />Удалить</Button>
      </div>
    </Modal>}
  </form>
}

const pages = {
  runs: { title: 'Запуски', Icon: Zap },
  instructions: { title: 'Общие инструкции', Icon: FileText },
  skills: { title: 'Навыки', Icon: Blocks },
  prompts: { title: 'Промпты', Icon: BookOpen },
  voice: { title: 'Голос', Icon: Headphones },
  mcp: { title: 'Инструменты MCP', Icon: SlidersHorizontal },
  diagnostics: { title: 'Диагностика', Icon: ChartNoAxesColumn },
}
type Page = keyof typeof pages | 'profiles'
const profileIcons = [CodeXml, Waypoints, ScanSearch]

export function Preferences({ catalog, refresh, close, section, running, refreshConnections }: {
  catalog: Catalog; refresh: () => void; close: () => void; section?: string; running?: number
  refreshConnections?: () => void
}) {
  const [id, select] = useState<string>()
  const initial = section === 'presets' ? 'prompts' : section === 'mcp-new' ? 'mcp' : section
  const [page, open] = useState<Page>(initial && Object.hasOwn(pages, initial) ? initial as Page : 'profiles')
  const profile = id === 'new' ? undefined : catalog.profiles.find(p => p.id === id) ?? catalog.profiles[0]
  return <section className="preferences min-h-0 flex-1 overflow-y-auto bg-panel" aria-label="Настройки"
    onKeyDown={event => {
      if (event.key === 'Escape' && !event.defaultPrevented && event.currentTarget.contains(event.target as Node)) close()
    }}>
    <div className="pref-grid">
      <nav className="pref-list" aria-label="Разделы настроек">
        <div className="flex items-center">
          <h3 className="grow font-semibold">Профили агентов</h3>
          <Button size="icon" variant="ghost" title="Новый профиль" onClick={() => { select('new'); open('profiles') }}>
            <Plus /><span className="sr-only">Создать</span>
          </Button>
        </div>
        {catalog.profiles.map((p, index) => {
          const Icon = profileIcons[index] ?? CodeXml
          const provider = settingsOf(catalog, asSelection(p)).connection?.provider
          return <button key={p.id} onClick={() => { select(p.id); open('profiles') }}
            aria-current={page === 'profiles' && profile?.id === p.id ? 'page' : undefined}>
            <Icon /><span>{p.name}<small>{provider ?? 'Подключение недоступно'}</small></span>
          </button>
        })}
        <hr />
        {(Object.keys(pages) as (keyof typeof pages)[]).map(key => {
          const { Icon, title } = pages[key]
          return <button key={key} aria-current={key === page ? 'page' : undefined} onClick={() => open(key)}>
            <Icon />{title}{key === 'mcp' && <McpBadge />}
          </button>
        })}
      </nav>
      <div className="pref-card">
        {page === 'profiles' ? <EditProfile key={profile?.id ?? 'new'} catalog={catalog} profile={profile} refresh={refresh}
          done={next => { select(next); refresh() }} /> :
          page === 'runs' || page === 'instructions' ? <Global runs={page === 'runs'} running={running} /> :
          page === 'mcp' ? <McpSettings showNew={section === 'mcp-new'} /> : page === 'skills' ? <SkillLibrary /> :
          page === 'diagnostics' ? <DiagnosticSettings /> : <InputSettings section={page} />}
        {page === 'runs' && <McpConnections connections={catalog.connections} refreshConnections={refreshConnections} />}
      </div>
    </div>
  </section>
}
