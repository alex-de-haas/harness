import { useState } from 'react'
import { ChevronDown, Settings2 } from 'lucide-react'
import { asSelection, manual, settingsOf } from './model'
import type { Catalog, ContextMode, Selection } from './model'
import { Button, Modal, ProviderIcon } from './ui'

type Props = {
  catalog: Catalog
  value: Selection
  change: (value: Selection) => void
}

export function TargetFields({ catalog, value, change }: Props) {
  const { connections } = catalog
  const { connection, model } = settingsOf(catalog, value)
  const providers = [...new Set(connections.map(c => c.provider))]
  const fromProvider = connections.filter(c => c.provider === connection?.provider)
  return <>
    <label>Провайдер
      <select value={connection?.provider ?? ''} onChange={event => {
        const rows = connections.filter(c => c.provider === event.target.value)
        change(manual(rows.find(c => c.ready !== false && c.models.length) ?? rows[0]))
      }}>
        {!connection && <option disabled value="">Выберите провайдера</option>}
        {providers.map(name => <option key={name}>{name}</option>)}
      </select>
    </label>
    <label>Подключение
      <select disabled={!connection} value={value.connectionId}
        onChange={event => change(manual(connections.find(c => c.id === event.target.value)))}>
        {fromProvider.map(c => <option key={c.id} value={c.id}>{c.name}{c.ready === false && ' · Недоступно'}</option>)}
      </select>
    </label>
    {connection?.ready === false && <p className="text-danger">{connection.reason || 'Подключение недоступно.'}</p>}
    <label>Модель
      <select disabled={!connection?.models.length} value={value.model}
        onChange={event => change(manual(connection, connection?.models.find(m => m.id === event.target.value)))}>
        {!model && <option value="" disabled>Выберите модель</option>}
        {connection?.models.map(m => <option key={m.id} value={m.id}>{m.name || m.id}</option>)}
      </select>
    </label>
    {!!model?.efforts.length && <label>Уровень рассуждения
      <select value={value.effort ?? ''} onChange={event => change({ ...value, effort: event.target.value, profileId: null })}>
        {model.efforts.map(e => <option key={e} value={e}>{localized(e)}</option>)}
      </select>
    </label>}
  </>
}

const efforts = new Map([
  ['minimal', 'Минимальное'], ['low', 'Низкое'], ['medium', 'Среднее'], ['high', 'Высокое'], ['xhigh', 'Очень высокое'],
])

function localized(value: string) { return efforts.get(value) ?? value }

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
  return <>
    <Button className="profile-picker" size="sm" variant="ghost" disabled={disabled} aria-haspopup="dialog"
      title={waiting ? 'Выбрать исполнителя для следующего сообщения' : 'Сменить исполнителя'} onClick={() => open('profile')}>
      <ProviderIcon appId={connection?.appId} className="size-[17px]" />
      <span className="truncate">{profileName}</span><ChevronDown />
    </Button>
    <Button className="model-picker" variant="ghost" size="sm" title={label || 'Выбрать модель'}
      aria-label={label || 'Выбрать модель'} aria-haspopup="dialog" disabled={disabled} onClick={() => open('model')}>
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
          <label>Профиль
            <select value={profileId ?? ''} onChange={event => choose(event.target.value || null)}>
              <option value="">Без профиля</option>
              {catalog.profiles.map(p => <option key={p.id} value={p.id}>{p.name}</option>)}
            </select>
          </label>
        </> : profile && <p className="text-muted">После применения ручных настроек профиль отключится.</p>}
        {chosen ? <div className="flex items-center gap-2 rounded-lg border bg-panel p-3">
          <ProviderIcon appId={preview.connection?.appId} className="size-7" />
          <span className="min-w-0 wrap-anywhere">
            {[preview.connection?.provider, preview.connection?.name, preview.model?.name || target.model,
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
    <select className="w-auto max-w-full py-1 text-xs" value={mode} onChange={e => change(e.target.value as ContextMode)}>
      <option value="none">Без контекста</option>
      <option value="last">Последний ответ</option>
      <option value="all">Вся история</option>
    </select>
  </label>
}
