import { useState } from 'react'
import { ChevronDown, Settings2 } from 'lucide-react'
import { asSelection, manual, settingsOf } from './model'
import type { Catalog, Connection, ContextMode, Selection } from './model'
import { Select } from './controls'
import { Button, Modal, ProviderIcon } from './ui'

type Props = {
  catalog: Catalog
  value: Selection
  change: (value: Selection) => void
}

// Two apps can share a name, and a single app can publish named providers.
function providerKey(c: Connection) { return JSON.stringify([c.appId, c.provider]) }

function providerHint(catalog: Catalog, selected?: Connection) {
  return selected?.appId && catalog.connections.some(c => c.provider === selected.provider && c.appId !== selected.appId)
    ? selected.appId : undefined
}

export function TargetFields({ catalog, value, change }: Props) {
  const { connections } = catalog
  const { connection, model } = settingsOf(catalog, value)
  const providers = new Map<string, Connection[]>()
  for (const c of connections) {
    const key = providerKey(c)
    const rows = providers.get(key)
    if (rows) rows.push(c)
    else providers.set(key, [c])
  }
  const selected = connection ? providerKey(connection) : ''
  const fromProvider = providers.get(selected) ?? []
  return <>
    <label>Провайдер
      <Select value={selected} placeholder="Выберите провайдера"
        options={Array.from(providers, ([key, [row]]) => ({
          value: key, label: [row.provider, providerHint(catalog, row)].filter(Boolean).join(' · '),
        }))}
        onValueChange={provider => {
          const rows = providers.get(provider) ?? []
          change(manual(rows.find(c => c.ready !== false && c.models.length) ?? rows[0]))
        }} />
    </label>
    <label>Подключение
      <Select disabled={!connection} value={value.connectionId} placeholder="Выберите подключение"
        onValueChange={id => change(manual(fromProvider.find(c => c.id === id)))}
        options={fromProvider.map(c => ({ value: c.id, label: c.name + (c.ready === false ? ' · Недоступно' : '') }))} />
    </label>
    {connection?.ready === false && <p className="text-danger">{connection.reason || 'Подключение недоступно.'}</p>}
    <label>Модель
      <Select value={value.model} placeholder="Выберите модель"
        onValueChange={id => change(manual(connection, connection?.models.find(m => m.id === id)))}
        options={connection?.models.map(m => ({ value: m.id, label: m.name || m.id })) ?? []} />
    </label>
    {!!model?.efforts.length && <label>Уровень рассуждения
      <Select value={value.effort ?? ''} placeholder="Выберите уровень"
        onValueChange={effort => change({ ...value, effort, profileId: null })}
        options={model.efforts.map(e => ({ value: e, label: localized(e) }))} />
    </label>}
  </>
}

const efforts = new Map([
  ['minimal', 'Минимальное'], ['low', 'Низкое'], ['medium', 'Среднее'], ['high', 'Высокое'], ['xhigh', 'Очень высокое'],
])

function localized(value: string) { return efforts.get(value) ?? value }

export function ProfileSelect({ catalog, value, change, disabled }: {
  catalog: Catalog; value: string | null; change: (id: string | null) => void; disabled?: boolean
}) {
  return <label>Профиль
    <Select value={value ?? ''} disabled={disabled} onValueChange={id => change(id || null)}
      options={[{ value: '', label: 'Без профиля' }, ...catalog.profiles.map(p => ({ value: p.id, label: p.name }))]} />
  </label>
}

export function Picker({ catalog, value, change, openSettings, disabled, existing, waiting }: Props & {
  openSettings: () => void; disabled: boolean; existing: boolean; waiting: boolean
}) {
  const [dialog, setDialog] = useState<'profile' | 'model' | null>(null)
  const [manualChoice, edit] = useState<Selection>(value)
  const [profileId, choose] = useState<string | null>(null)
  const { label, profile, connection, model } = settingsOf(catalog, value)
  const chosen = catalog.profiles.find(p => p.id === profileId)
  const target = chosen ? asSelection(chosen) : manualChoice
  const preview = settingsOf(catalog, target)
  const open = (kind: 'profile' | 'model') => {
    edit({ ...value, profileId: null })
    choose(kind === 'profile' ? profile?.id ?? null : null)
    setDialog(kind)
  }
  const close = () => setDialog(null)
  const profileName = profile?.name ?? (value.profileId ? 'Профиль недоступен' : 'Без профиля')
  const display = [connection?.provider, model?.name || value.model].filter(Boolean).join(' · ')
  const title = [label, providerHint(catalog, connection)].filter(Boolean).join(' · ') || 'Выбрать модель'
  return <>
    <Button className="profile-picker" size="sm" variant="ghost" disabled={disabled} aria-haspopup="dialog"
      title={waiting ? 'Выбрать исполнителя для следующего сообщения' : 'Сменить исполнителя'} onClick={() => open('profile')}>
      <ProviderIcon appId={connection?.appId} className="size-[17px]" />
      <span className="truncate">{profileName}</span><ChevronDown />
    </Button>
    <Button className="model-picker" variant="ghost" size="sm" title={title}
      aria-label={title} aria-haspopup="dialog" disabled={disabled} onClick={() => open('model')}>
      <span className="truncate">{display || 'Выбрать модель'}</span>
      {value.effort && <span className="effort truncate">· {localized(value.effort)}</span>}
      <ChevronDown />
    </Button>
    {dialog && <Modal title={dialog === 'model' ? 'Выбор модели' : existing ? 'Сменить исполнителя' : 'Исполнитель'} close={close}>
      <form className="fields" onSubmit={event => { event.preventDefault(); if (preview.valid) { change(target); close() } }}>
        {dialog === 'profile' ? <>
          {existing && <p className="text-muted">{waiting
            ? 'Смена исполнителя произойдёт, когда очередь дойдёт до следующего сообщения.'
            : 'У нового исполнителя начнётся отдельная сессия. История чата сохранится.'}</p>}
          <ProfileSelect catalog={catalog} value={profileId} change={choose} />
        </> : profile && <p className="text-muted">После применения ручных настроек профиль отключится.</p>}
        {chosen ? <div className="flex items-center gap-2 rounded-lg border bg-panel p-3">
          <ProviderIcon appId={preview.connection?.appId} className="size-7" />
          <span className="min-w-0 wrap-anywhere">
            {[preview.connection?.provider, providerHint(catalog, preview.connection), preview.connection?.name, preview.model?.name || target.model,
              target.effort && localized(target.effort)].filter(Boolean).join(' · ')}
            {!preview.valid && <span className="block text-danger">{preview.connection?.reason || 'Подключение или модель недоступны.'}</span>}
          </span>
        </div> : <div className="target-fields"><TargetFields catalog={catalog} value={manualChoice} change={edit} /></div>}
        <div className="flex flex-wrap items-center justify-end gap-2 border-t pt-4">
          {dialog === 'profile' && <Button variant="ghost" size="sm" className="mr-auto" onClick={() => { close(); openSettings() }}>
            <Settings2 />Настроить профили
          </Button>}
          <Button type="submit" disabled={!preview.valid}>Применить</Button>
        </div>
      </form>
    </Modal>}
  </>
}

export function Transfer({ mode, change, fresh }: { mode: ContextMode; change: (mode: ContextMode) => void; fresh?: boolean }) {
  return <label className="flex min-w-0 flex-1 flex-wrap items-center justify-between gap-1 text-xs font-medium">
    {fresh ? 'Новый контекст' : 'Новый исполнитель'}
    <Select className="h-8 w-auto max-w-full px-2.5 text-xs" value={mode} onValueChange={change}
      options={[
        { value: 'none', label: 'Без контекста' },
        { value: 'last', label: 'Последний ответ' },
        { value: 'all', label: 'Вся история' },
      ]} />
  </label>
}
