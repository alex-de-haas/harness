import { useState } from 'react'
import { Bot, ChevronDown, Settings2, UserRound } from 'lucide-react'
import { asSelection, manual, settingsOf } from './model'
import type { Catalog, ContextMode, Selection } from './model'
import { Button, Modal } from './ui'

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
        {model.efforts.map(e => <option key={e} value={e}>{e}</option>)}
      </select>
    </label>}
  </>
}

export function Picker({ catalog, value, change, openSettings, disabled }: Props & { openSettings: () => void; disabled: boolean }) {
  const [dialog, setDialog] = useState<'profile' | 'model' | null>(null)
  const [manualChoice, edit] = useState<Selection>(value)
  const { label, profile } = settingsOf(catalog, value)
  const close = () => setDialog(null)
  const select = (selection: Selection) => { change(selection); close() }
  const profileName = profile?.name ?? (value.profileId ? 'Профиль недоступен' : 'Без профиля')
  return <>
    <Button className="profile-picker min-w-0 shrink text-ink" size="sm" variant="ghost" disabled={disabled}
      title={profileName} onClick={() => setDialog('profile')}>
      <UserRound /><span className="truncate">{profileName}</span><ChevronDown className="size-3" />
    </Button>
    <Button className="min-w-0 shrink" variant="ghost" size="sm" title={label || 'Выбрать модель'}
      disabled={disabled} onClick={() => { edit({ ...value, profileId: null }); setDialog('model') }}>
      <Bot /><span className="truncate">{label || 'Выбрать модель'}</span><ChevronDown className="size-3" />
    </Button>
    {dialog === 'profile' && <Modal title="Профиль агента" close={close}>
      <div className="flex flex-col gap-1">
        <Button className="justify-start" variant="ghost" onClick={() => select({ ...value, profileId: null })}>
          <UserRound />Без профиля
        </Button>
        {catalog.profiles.map(p => <button key={p.id} className="rounded-lg px-4 py-2 text-left hover:bg-soft"
          onClick={() => select(asSelection(p))}>
          <strong>{p.name}</strong><div className="text-sm text-muted">{settingsOf(catalog, asSelection(p)).label}</div>
        </button>)}
        <hr className="my-2" />
        <Button variant="ghost" className="justify-start" onClick={() => { close(); openSettings() }}>
          <Settings2 />Настроить профили
        </Button>
      </div>
    </Modal>}
    {dialog === 'model' && <Modal title="Выбор модели" close={close}>
      <form className="fields" onSubmit={event => { event.preventDefault(); select(manualChoice) }}>
        {profile && <p className="text-muted">После применения ручных настроек профиль отключится.</p>}
        <TargetFields catalog={catalog} value={manualChoice} change={edit} />
        <Button type="submit" className="self-end" disabled={!settingsOf(catalog, manualChoice).valid}>Применить</Button>
      </form>
    </Modal>}
  </>
}

export function Transfer({ mode, change, fresh }: { mode: ContextMode; change: (mode: ContextMode) => void; fresh?: boolean }) {
  return <label className="flex flex-wrap items-center gap-2 px-1 pb-2 text-xs text-muted">
    {fresh ? 'Новый контекст' : 'Новый исполнитель'}
    <select className="w-auto py-1 text-xs" value={mode} onChange={e => change(e.target.value as ContextMode)}>
      <option value="none">Без контекста</option>
      <option value="last">Последний ответ</option>
      <option value="all">Вся история</option>
    </select>
  </label>
}
