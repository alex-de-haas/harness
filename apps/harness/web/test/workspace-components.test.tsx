// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import './controls'
import { ManageArea } from '../src/WorkspaceActions'
import { AddRepository } from '../src/WorkspaceSources'
import { WorkspaceSwitch } from '../src/WorkspaceSwitch'
import type { Activation, Inspection } from '../src/workspaces'

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

const apps = [{ id: 'editor', name: 'Редактор' }, { id: 'stats', name: 'Статистика' }]
const core = { available: true, sourceRevision: 'rev' }
const checkbox = (name: string) => screen.getByRole('checkbox', { name })
const button = (name: string) => screen.getByRole('button', { name })
const disabled = (element: HTMLElement) => element.hasAttribute('disabled')

it('allows creating an empty area when Core is unavailable', async () => {
  const fetch = vi.fn()
    .mockResolvedValueOnce(Response.json({ apps: [], core: { available: false, reason: 'Исходники не настроены' } }))
    .mockResolvedValueOnce(Response.json({ id: 'area' }))
  vi.stubGlobal('fetch', fetch)
  const done = vi.fn()
  render(<ManageArea action={{ type: 'create' }} chats={[]} areas={[]} done={done} deleted={vi.fn()} close={vi.fn()} />)
  expect(await screen.findByText('Исходники не настроены')).toBeTruthy()
  expect(disabled(checkbox('Hosty Core'))).toBe(true)
  fireEvent.change(screen.getByLabelText('Название'), { target: { value: 'Сборка' } })
  fireEvent.click(button('Создать'))
  await waitFor(() => expect(done).toHaveBeenCalledWith('area', undefined))
  expect(fetch).toHaveBeenCalledTimes(2)
})

it('preserves the area and earlier sources after a later component fails to attach', async () => {
  const fetch = vi.fn()
    .mockResolvedValueOnce(Response.json({ apps, core }))
    .mockResolvedValueOnce(Response.json({ id: 'area' }))
    .mockResolvedValueOnce(Response.json({ ok: true }))
    .mockResolvedValueOnce(Response.json({ error: 'Ошибка подключения' }, { status: 409 }))
  vi.stubGlobal('fetch', fetch)
  const done = vi.fn()
  render(<ManageArea action={{ type: 'create' }} chats={[]} areas={[]} done={done} deleted={vi.fn()} close={vi.fn()} />)
  fireEvent.change(screen.getByLabelText('Название'), { target: { value: 'Сборка' } })
  fireEvent.click(await screen.findByRole('checkbox', { name: 'Редактор' }))
  fireEvent.click(checkbox('Hosty Core'))
  fireEvent.click(checkbox('Статистика'))
  fireEvent.click(button('Создать'))
  await waitFor(() => expect(done).toHaveBeenCalledWith('area', undefined))
  expect(fetch.mock.calls.slice(1).map(([path, init]) => [path, JSON.parse(init.body)])).toEqual([
    ['/api/workspaces', { title: 'Сборка' }],
    ['/api/workspaces/area/repositories', { requestId: expect.any(String), appId: 'editor' }],
    ['/api/workspaces/area/repositories', { requestId: expect.any(String), target: { kind: 'core', sourceRevision: 'rev' } }],
  ])
})

it('keeps the existing app-only picker usable on older hosts', async () => {
  vi.stubGlobal('fetch', vi.fn().mockResolvedValue(Response.json({ apps })))
  render(<AddRepository path="workspaces/w" refresh={vi.fn()} close={vi.fn()} trees={[]} />)
  expect(await screen.findByRole('radio', { name: 'Редактор' })).toBeTruthy()
  expect(screen.queryByRole('radio', { name: 'Hosty Core' })).toBeNull()
})

function review({ denied = false, pending, separateBinding = false, changeSource = false }: {
  denied?: boolean; pending?: Activation; separateBinding?: boolean; changeSource?: boolean
} = {}) {
  const calls: { path: string; body: Record<string, unknown> }[] = []
  vi.stubGlobal('fetch', vi.fn(async (path: string, init: RequestInit) => {
    const body = JSON.parse(String(init.body))
    calls.push({ path, body })
    if (!path.endsWith('/plan')) return Response.json({ ok: true })
    const { coreSelected, apps: choices = [] } = body.selection
    if (coreSelected && denied) return Response.json({}, { status: 403 })
    return Response.json({
      plan: { participants: [
        ...apps.map(({ id, name }) => ({ id, name, kind: 'app',
          selected: !choices.some((p: { appId: string; selected: boolean }) => p.appId === id && !p.selected) })),
        { id: 'hosty:core', name: 'Core', worktreeId: changeSource && coreSelected ? 'other' : 't', kind: 'core', selected: coreSelected },
      ] },
      planDigest: 'digest-' + calls.length, consequences: ['План ' + calls.length],
    })
  }))
  const data: Inspection = {
    workspace: { id: 'w', title: 'Сборка', pinned: false, completed: false, updatedAt: '' },
    applications: {}, environments: [], activations: pending ? [pending] : [],
    detail: { worktrees: [
      { id: 't', repository: 'acme/repo', branch: 'feat', core: !separateBinding,
        apps: apps.map(({ id, name }) => ({ appId: id, name, installed: true })), pullRequests: [] },
      ...(separateBinding ? [{ id: 'old', repository: 'acme/old', branch: 'feat', core: true, apps: [], pullRequests: [] }] : []),
    ] },
  }
  render(<WorkspaceSwitch data={data} refresh={vi.fn()} />)
  fireEvent.click(button(pending ? 'Продолжить переключение' : 'Переключить компоненты'))
  return calls
}

it('does not preselect a repository match when Core was bound to a different checkout', async () => {
  const calls = review({ separateBinding: true })
  await screen.findByText('Ядро найдено в репозитории приложения.')
  expect(checkbox('Hosty Core').getAttribute('aria-checked')).toBe('false')
  expect(calls).toHaveLength(1)
  fireEvent.click(checkbox('Hosty Core'))
  await screen.findByText('План 2')
  expect(calls[1].body.selection).toEqual({ coreSelected: true })
})

it('discards the switch dialog when a new review selects another Core checkout', async () => {
  const calls = review({ separateBinding: true, changeSource: true })
  fireEvent.click(await screen.findByRole('checkbox', { name: 'Hosty Core' }))
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull())
  expect(calls).toHaveLength(2)
  expect(calls.every(c => c.path.endsWith('/plan'))).toBe(true)
})

it('replans each change and applies exactly the last reviewed selection and digest', async () => {
  const calls = review()
  await screen.findByText('План 2')
  fireEvent.click(checkbox('Редактор'))
  await screen.findByText('План 3')
  fireEvent.click(checkbox('Hosty Core'))
  await screen.findByText('План 4')
  expect(calls[3].body.selection).toEqual({ coreSelected: false, apps: [{ appId: 'editor', selected: false }] })
  fireEvent.click(button('Переключить'))
  await waitFor(() => expect(calls).toHaveLength(5))
  expect(calls[4]).toEqual({ path: '/api/workspaces/w/activation/apply',
    body: { selection: calls[3].body.selection, planDigest: 'digest-4', requestId: expect.any(String) } })
})

it('uses the available application plan if Core activation is denied', async () => {
  const calls = review({ denied: true })
  await screen.findByText('План 3')
  expect(disabled(checkbox('Hosty Core'))).toBe(true)
  fireEvent.click(button('Переключить'))
  await waitFor(() => expect(calls).toHaveLength(4))
  expect(calls[3].body).toMatchObject({ selection: { coreSelected: false }, planDigest: 'digest-3' })
})

it('does not reselect Core or other apps when resuming an app-only switch', async () => {
  const calls = review({ pending: { phase: 'preparing', id: 'existing', apps: ['stats'] } })
  await screen.findByText('План 2')
  expect(disabled(checkbox('Hosty Core'))).toBe(true)
  fireEvent.click(button('Переключить'))
  await waitFor(() => expect(calls).toHaveLength(3))
  expect(calls[2].body).toEqual({ requestId: 'existing', planDigest: 'digest-2',
    selection: { coreSelected: false, apps: [{ appId: 'editor', selected: false }] } })
})
