import { useState } from 'react'
import { Cpu, GitBranch, X } from 'lucide-react'
import { api, requestId } from './api'
import { useAction, useData } from './data'
import { Checkbox, Input, RadioGroup, RadioGroupItem } from './controls'
import { Button, Loading, Modal, Retry, cn } from './ui'
import { GitHubPicker } from './GitHubPicker'
import type { Tree } from './workspaces'

export const coreComponentId = 'hosty:core'
type Catalog = {
  apps: { id: string; name: string }[]
  core?: { available: boolean; sourceRevision?: string; sourceRef?: string; reason?: string }
}

type Choice = { id: string; name: string; requestId: string; sourceRevision?: string; branch?: string; connectionId?: string; account?: string; defaultBranch?: string }

// The reserved identifier belongs to the picker only. The server retains the
// original request (including the branch and revision) for an uncertain retry.
export function attachSource(path: string, choice: Pick<Choice, 'id' | 'requestId' | 'sourceRevision' | 'branch' | 'connectionId'>) {
  const { id, requestId, sourceRevision, branch } = choice
  if (id.startsWith('github:')) {
    return api(path + '/repositories', 'POST', {
      requestId, targetBranch: branch?.trim() || undefined,
      target: { kind: 'repository', repository: id.slice(7), connectionId: choice.connectionId },
    })
  }
  return api(path + '/repositories', 'POST', id === coreComponentId
    ? { requestId, target: { kind: 'core', sourceRevision }, targetBranch: branch?.trim() || undefined }
    : { requestId, appId: id })
}

export function useSources(enabled: boolean, trees: Tree[] = []) {
  const catalog = useData<Catalog>(enabled ? 'workspace-apps' : null)
  const [choices, set] = useState<Choice[]>([])
  const linked = new Set(trees.flatMap(tree => tree.apps.map(app => app.appId)))
  if (trees.some(tree => tree.core)) linked.add(coreComponentId)
  const core = catalog.data?.core
  const options = [
    ...(core ? [{ id: coreComponentId, name: 'Hosty Core' }] : []),
    ...(catalog.data?.apps ?? []).filter(app => app.id !== coreComponentId),
  ].filter(item => !linked.has(item.id))
  const attached = trees.flatMap(t => t.standaloneRepository ? [t.standaloneRepository.toLowerCase()] : [])
  const valid = choices.every(choice => choice.connectionId
    ? !attached.includes(choice.name.toLowerCase())
    : options.some(o => o.id === choice.id)
    && (choice.id !== coreComponentId || (core?.available && choice.sourceRevision === core.sourceRevision)))
  return { ...catalog, options, choices, set, valid, attached }
}

export function SourcePicker({ sources, multiple = false, busy }: {
  sources: ReturnType<typeof useSources>; multiple?: boolean; busy: boolean
}) {
  const [search, find] = useState('')
  const [github, browse] = useState(false)
  const { data, error, refresh, choices, set, options, valid } = sources
  if (error) return <Retry error={error} refresh={refresh} />
  if (!data) return <Loading />
  const core = choices.find(choice => choice.id === coreComponentId)
  const matches = (option: { id: string; name: string }, value: string) =>
    (option.name + ' ' + (option.id === coreComponentId ? 'ядро' : option.id)).toLowerCase().includes(value.trim().toLowerCase())
  const visible = options.filter(option => matches(option, search))
  function choose(id: string) {
    const item = options.find(o => o.id === id)
    if (!item || (id === coreComponentId && !data?.core?.available)) return
    const next = { ...item, requestId: requestId(), sourceRevision: id === coreComponentId ? data?.core?.sourceRevision : undefined }
    set(multiple
      ? choices.some(c => c.id === id) ? choices.filter(c => c.id !== id) : [...choices, next]
      : [next])
  }
  const repositories = choices.filter(c => c.connectionId)
  const rows = visible.map(option => {
    const isCore = option.id === coreComponentId
    const disabled = isCore && !data.core?.available
    const selected = choices.some(c => c.id === option.id)
    return <label key={option.id} className={cn('flex flex-row items-center gap-2.5 rounded-lg px-2.5 py-2',
      disabled ? 'cursor-default text-muted' : 'cursor-pointer hover:bg-soft', selected && 'bg-soft')}>
      {multiple
        ? <Checkbox aria-label={option.name} disabled={disabled || busy} checked={selected} onCheckedChange={() => choose(option.id)} />
        : <RadioGroupItem aria-label={option.name} disabled={disabled || busy} value={option.id} />}
      <span className="min-w-0 wrap-anywhere">{option.name}
        <small className="block font-normal text-muted">{isCore
          ? disabled ? data.core?.reason || 'Исходники ядра недоступны' : 'Ядро платформы'
          : option.id}</small>
      </span>
      {isCore && <Cpu className="ml-auto text-muted" />}
    </label>
  })
  const scroll = cn('space-y-0.5 overflow-y-auto overscroll-contain', multiple ? 'max-h-[27dvh]' : 'max-h-[42dvh]')
  return <div className="space-y-2">
    {multiple && <div className="flex items-center justify-between gap-2">
      <span className="font-medium">Компоненты</span>
      <span className="text-xs text-muted">{choices.length ? 'Выбрано · ' + choices.length : 'Необязательно'}</span>
    </div>}
    <div className="flex items-center gap-1">
      <Button size="sm" variant={!github ? 'outline' : 'ghost'} aria-pressed={!github} disabled={busy}
        onClick={() => { browse(false); if (github && !multiple) set([]) }}>Приложения и Core</Button>
      <Button size="sm" variant={github ? 'outline' : 'ghost'} aria-pressed={github} disabled={busy}
        onClick={() => { browse(true); if (!github && !multiple) set([]) }}><GitBranch />GitHub</Button>
    </div>
    {github ? (multiple || !choices.length) && <GitHubPicker busy={busy} linked={[...sources.attached, ...repositories.map(c => c.name.toLowerCase())]}
      choose={(name, connectionId, account, defaultBranch) => {
        const choice = { id: 'github:' + name, name, requestId: requestId(), connectionId, account, defaultBranch }
        set(multiple ? [...choices, choice] : [choice])
      }} /> : <>
      {(options.length > 5 || search) && <Input type="search" aria-label="Поиск компонентов" placeholder="Название или идентификатор"
        disabled={busy} value={search}
        onKeyDown={event => { if (event.key === 'Enter') event.preventDefault() }}
        onChange={event => {
          find(event.target.value)
          if (!multiple && choices[0] && !matches(choices[0], event.target.value)) set([])
        }} />}
      {!visible.length ? <p className="text-muted">Нет подходящих компонентов</p>
        : multiple ? <div role="group" aria-label="Компоненты" className={scroll}>{rows}</div>
          : <RadioGroup aria-label="Компонент" className={cn('gap-0', scroll)}
            value={choices[0]?.id ?? ''} disabled={busy} onValueChange={choose}>{rows}</RadioGroup>}
    </>}
    {repositories.length > 0 && <p className="text-xs text-muted">
      Код, в том числе из приватных репозиториев, будет доступен администраторам с правами на рабочие области.
    </p>}
    {repositories.map(repo => <div key={repo.id} className="space-y-1.5 rounded-lg border p-2.5">
      <div className="flex items-center gap-2">
        <GitBranch className="shrink-0 text-muted" />
        <span className="min-w-0 flex-1 wrap-anywhere font-medium">{repo.name}
          <small className="block font-normal text-muted">{repo.account}</small>
        </span>
        <Button size="sm" variant="ghost" aria-label={'Убрать ' + repo.name} disabled={busy}
          onClick={() => set(choices.filter(c => c !== repo))}><X /></Button>
      </div>
      <label className="flex flex-col gap-1 text-xs text-muted">Целевая ветка
        <Input aria-label={'Ветка ' + repo.name} value={repo.branch ?? ''} disabled={busy} autoComplete="off" spellCheck={false}
          placeholder={repo.defaultBranch || 'По умолчанию'}
          onChange={event => set(choices.map(c => c === repo
            ? { ...c, branch: event.target.value, requestId: requestId() } : c))} />
      </label>
    </div>)}
    {!valid ? <div role="alert" className="text-caution">Каталог изменился.
      <Button variant="ghost" size="sm" onClick={() => set([])}>Выбрать заново</Button>
    </div> : core && <label className="flex flex-col gap-1.5 pt-1 font-medium">
      Ветка ядра
      <Input aria-label="Ветка ядра" value={core.branch ?? ''} disabled={busy} autoComplete="off" spellCheck={false}
        placeholder={data.core?.sourceRef || 'По умолчанию'}
        onChange={event => set(choices.map(c => c === core
          ? { ...c, branch: event.target.value, requestId: requestId() } : c))} />
      <small className="font-normal text-muted">Если в настройках ядра указан тег, укажите ветку для разработки.</small>
    </label>}
    {choices.length > 0 && <p className="text-xs text-muted">Подключатся только исходники. Запущенные версии сохранятся.</p>}
  </div>
}

export function AddRepository({ path, refresh, close, trees }: {
  path: string; refresh: () => void; close: () => void; trees: Tree[]
}) {
  const sources = useSources(true, trees)
  const { busy, run } = useAction()
  const choice = sources.choices[0]
  return <Modal title="Добавить репозиторий" close={() => { if (!busy) close() }}>
    <SourcePicker sources={sources} busy={busy} />
    <div className="mt-4 flex justify-end gap-2">
      <Button variant="outline" onClick={close} disabled={busy}>Отмена</Button>
      <Button disabled={busy || !choice || !sources.valid || !!sources.error} onClick={() => run(async () => {
        try { await attachSource(path, choice) }
        finally { refresh() }
        close()
      })}>{busy ? 'Добавляем…' : 'Добавить'}</Button>
    </div>
  </Modal>
}
