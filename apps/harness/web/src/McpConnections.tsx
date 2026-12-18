import { useState } from 'react'
import { RotateCw } from 'lucide-react'
import { api } from './api'
import { Checkbox } from './controls'
import { requestMark, useAction, useData } from './data'
import type { Connection } from './model'
import { IconButton, Loading, ProviderIcon, Retry } from './ui'

type Grants = { connections: { connectionId: string; bindingRevision: string }[] }
const path = 'settings/mcp-connections'

export function McpConnections({ connections, refreshConnections }: {
  connections: Connection[]; refreshConnections?: () => void
}) {
  const { data, started, error, refresh } = useData<Grants>(path)
  const [saved, setSaved] = useState<{ mark: number; grants?: Grants }>()
  const { run, busy } = useAction()
  const grants = saved && saved.mark > (started ?? 0) ? saved.grants : data
  const enabled = new Map(grants?.connections?.map(c => [c.connectionId, c.bindingRevision]))
  const rows = new Map<string, Connection | undefined>(connections.map(c => [c.id, c]))
  // Keep the revoke control when an installation disappears or changes revision.
  for (const id of enabled.keys()) if (!rows.has(id)) rows.set(id, undefined)

  function reload() {
    refresh()
    refreshConnections?.()
  }

  function toggle(connectionId: string, allow: boolean) {
    void run(async () => {
      try {
        const grants = await api<Grants>(path, 'PUT', {
          connectionId, enabled: allow, bindingRevision: enabled.get(connectionId),
        })
        setSaved({ grants, mark: requestMark() })
      } catch (error) {
        // Do not offer a stale revision again while reconciling a failed write.
        setSaved({ mark: requestMark() })
        reload()
        throw error
      }
    })
  }

  return <section className="mt-6 border-t pt-5" aria-labelledby="direct-mcp-title">
    <div className="flex items-center justify-between gap-2">
      <h3 id="direct-mcp-title" className="font-semibold">Запуск через MCP без профиля</h3>
      <IconButton title="Обновить подключения" disabled={busy} onClick={reload}><RotateCw /></IconButton>
    </div>
    <p className="mt-1 text-sm text-muted">Внешние клиенты MCP смогут запускать чаты через отмеченные подключения и выбирать модель и уровень рассуждений.</p>
    {error ? <Retry error={error} refresh={reload} /> : !grants ? <Loading /> :
      !rows.size ? <p className="mt-3 text-sm text-muted">Добавьте подключение в настройках провайдера.</p> :
      <div className="mt-2 divide-y" aria-busy={busy}>
        {Array.from(rows, ([id, connection]) => {
          const ready = connection && connection.ready !== false && connection.models.length > 0
          const checked = enabled.has(id)
          return <label key={id} className="flex items-center gap-3 py-3">
            <Checkbox checked={checked} disabled={busy || (!ready && !checked)}
              onCheckedChange={value => toggle(id, value === true)} />
            <ProviderIcon appId={connection?.appId} />
            <span className="min-w-0 wrap-anywhere">
              <span className="font-medium">{connection?.name ?? 'Подключение ' + id.slice(0, 12)}</span>
              {connection && <small>{[connection.provider, connection.appId].filter(Boolean).join(' · ')}</small>}
              {!ready && <small>{checked ? 'Подключение недоступно. Доступ можно отозвать.' : connection?.reason || 'Недоступно'}</small>}
            </span>
          </label>
        })}
      </div>}
    <small className="mt-2">Изменения сохраняются сразу. Доступ к инструментам и делегирование настраиваются отдельно.</small>
  </section>
}
