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

const connection = { id: 'github-1', label: 'Work', accountName: 'team' }

it('chooses a repository and branch for a new workspace without listing the account', async () => {
  const fetch = vi.fn()
    .mockResolvedValueOnce(Response.json({ apps: [] }))
    .mockResolvedValueOnce(Response.json({ connections: [connection], canList: false }))
    .mockResolvedValueOnce(Response.json({ id: 'area' }))
    .mockResolvedValueOnce(Response.json({ ok: true }))
  vi.stubGlobal('fetch', fetch)
  const done = vi.fn()
  render(<ManageArea action={{ type: 'create' }} chats={[]} areas={[]} done={done} deleted={vi.fn()} close={vi.fn()} />)
  fireEvent.change(screen.getByLabelText('Название'), { target: { value: 'Catalog' } })
  fireEvent.click(await screen.findByRole('button', { name: 'GitHub' }))
  const field = await screen.findByLabelText('Репозиторий GitHub')
  fireEvent.change(field, { target: { value: 'https://other.invalid/repo' } })
  expect(screen.queryByText(/Выбрать https:/)).toBeNull()
  fireEvent.change(field, { target: { value: 'team/catalog' } })
  fireEvent.click(button('Выбрать team/catalog'))
  fireEvent.change(screen.getByLabelText('Ветка team/catalog'), { target: { value: ' review ' } })
  fireEvent.click(button('Создать'))
  await waitFor(() => expect(done).toHaveBeenCalledWith('area', undefined))
  expect(fetch.mock.calls.map(([url]) => url)).toEqual([
    '/api/workspace-apps', '/api/workspace-github', '/api/workspaces', '/api/workspaces/area/repositories',
  ])
  expect(JSON.parse(fetch.mock.calls[3][1].body)).toEqual({
    requestId: expect.any(String), targetBranch: 'review',
    target: { kind: 'repository', repository: 'team/catalog', connectionId: 'github-1' },
  })
})

it('pages through GitHub in an existing workspace and prevents duplicate selection', async () => {
  const fetch = vi.fn()
    .mockResolvedValueOnce(Response.json({ apps, core }))
    .mockResolvedValueOnce(Response.json({ connections: [connection], canList: true }))
    .mockResolvedValueOnce(Response.json({ repositories: [{ fullName: 'Team/Existing' }], nextPage: 2 }))
    .mockResolvedValueOnce(Response.json({ repositories: [{ fullName: 'team/catalog', defaultBranch: 'main' }] }))
    .mockResolvedValueOnce(Response.json({ ok: true }))
  vi.stubGlobal('fetch', fetch)
  const close = vi.fn()
  render(<AddRepository path="workspaces/w" refresh={vi.fn()} close={close} trees={[
    { id: 'r', repository: 'team/existing', standaloneRepository: 'team/existing', branch: 'feat', apps: [], pullRequests: [] },
  ]} />)
  fireEvent.click(await screen.findByRole('button', { name: 'GitHub' }))
  expect(disabled(await screen.findByRole('button', { name: /Team\/Existing/ }))).toBe(true)
  fireEvent.click(button('Далее'))
  fireEvent.click(await screen.findByRole('button', { name: 'team/catalog' }))
  expect(screen.getByLabelText('Ветка team/catalog').getAttribute('placeholder')).toBe('main')
  fireEvent.click(button('Добавить'))
  await waitFor(() => expect(close).toHaveBeenCalled())
  expect(fetch.mock.calls[3][0]).toBe('/api/workspace-github/list?connection=github-1&page=2')
  expect(JSON.parse(fetch.mock.calls[4][1].body)).toEqual({
    requestId: expect.any(String),
    target: { kind: 'repository', repository: 'team/catalog', connectionId: 'github-1' },
  })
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
      plan: { coreInstance: 'current', coreSourceRevision: 'rev', participants: [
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

function reviewWithProfiles(pending?: Activation) {
  const calls: { path: string; body: Record<string, unknown> }[] = []
  vi.stubGlobal('fetch', vi.fn(async (path: string, init: RequestInit) => {
    const body = JSON.parse(String(init.body))
    calls.push({ path, body })
    if (!path.endsWith('/plan')) return Response.json({ ok: true })
    const choices = body.selection.apps ?? []
    const runtime = choices.find((c: { appId: string }) => c.appId === 'editor')?.runtime
    return Response.json({
      plan: { participants: [
        { id: 'editor', name: 'Редактор', kind: 'app', availableRuntimes: ['dev', 'docker-dev'],
          targetRuntime: runtime, selected: !!runtime, unavailable: runtime ? null : 'Choose a development profile.' },
        { id: 'stats', name: 'Статистика', kind: 'app',
          selected: !choices.some((c: { appId: string }) => c.appId === 'stats') },
      ] },
      planDigest: 'digest-' + calls.length, consequences: ['План ' + calls.length],
    })
  }))
  const data: Inspection = {
    workspace: { id: 'w', title: 'Сборка', pinned: false, completed: false, updatedAt: '' },
    applications: {}, environments: [], activations: pending ? [pending] : [],
    detail: { worktrees: [{ id: 't', repository: 'acme/repo', branch: 'feat',
      apps: apps.map(({ id, name }) => ({ appId: id, name, installed: true })), pullRequests: [] }] },
  }
  render(<WorkspaceSwitch data={data} refresh={vi.fn()} />)
  fireEvent.click(button(pending ? 'Продолжить переключение' : 'Переключить компоненты'))
  return calls
}

async function chooseDockerProfile(initialPlan: number) {
  await screen.findByText('План ' + initialPlan)
  expect(disabled(checkbox('Редактор'))).toBe(true)
  fireEvent.keyDown(screen.getByRole('combobox', { name: 'Профиль запуска Редактор' }), { key: 'Enter' })
  fireEvent.click(await screen.findByRole('option', { name: 'docker-dev' }))
  await screen.findByText('План ' + (initialPlan + 1))
  expect(checkbox('Редактор').getAttribute('aria-checked')).toBe('true')
}

it('reviews the chosen development profile and keeps it when toggling another app', async () => {
  const calls = reviewWithProfiles()
  await chooseDockerProfile(2)
  fireEvent.click(checkbox('Статистика'))
  await screen.findByText('План 4')
  const selection = { coreSelected: false, apps: [
    { appId: 'editor', selected: true, runtime: 'docker-dev' }, { appId: 'stats', selected: false },
  ] }
  expect(calls[3].body.selection).toEqual(selection)
  fireEvent.click(button('Переключить'))
  await waitFor(() => expect(calls[4]?.body).toMatchObject({ selection, planDigest: 'digest-4' }))
})

it('waits for the original profile before resuming the same request', async () => {
  const calls = reviewWithProfiles({ phase: 'preparing', id: 'saved', apps: ['editor', 'stats'] })
  await screen.findByText('План 1')
  expect(disabled(button('Переключить'))).toBe(true)
  await chooseDockerProfile(1)
  expect(disabled(checkbox('Статистика'))).toBe(true)
  fireEvent.click(button('Переключить'))
  await waitFor(() => expect(calls[2]?.body).toEqual({
    requestId: 'saved', planDigest: 'digest-2',
    selection: { coreSelected: false, apps: [{ appId: 'editor', selected: true, runtime: 'docker-dev' }] },
  }))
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

it.each([
  ['previous', 'rev', true, true],
  ['current', 'old', true, true],
  ['current', 'rev', true, false],
  ['previous', 'rev', false, false],
] as const)('checks retained preparation %s/%s released=%s before replacing its ID', async (coreInstance, coreSourceRevision, preparationReleased, replace) => {
  const calls = review({ pending: { phase: 'preparing', id: 'existing', apps: ['stats'],
    coreInstance, coreSourceRevision, preparationReleased } })
  await screen.findByText('План 2')
  expect(calls.every(c => c.path.endsWith('/plan'))).toBe(true)
  expect(!!screen.queryByText(/начнётся новая попытка/)).toBe(replace)
  expect(disabled(checkbox('Статистика'))).toBe(!replace)
  fireEvent.click(button('Переключить'))
  await waitFor(() => expect(calls).toHaveLength(3))
  expect(calls[2].body).toEqual({
    requestId: replace ? expect.any(String) : 'existing', planDigest: 'digest-2',
    selection: { coreSelected: false, apps: [{ appId: 'editor', selected: false }] },
  })
  expect(calls[2].body.requestId !== 'existing').toBe(replace)
})

function movieStudio(): Inspection {
  return {
    workspace: { id: 'movie', title: 'Киностудия', pinned: false, completed: false, updatedAt: '' },
    applications: {}, environments: [], activations: [{
      phase: 'preparing', id: 'old', apps: ['studio'], coreInstance: 'old',
      preparationReleased: true, error: 'Preparation failed',
    }],
    detail: { worktrees: [{ id: 't', repository: 'acme/repo', branch: 'feat',
      apps: [{ appId: 'studio', name: 'Movie Studio', installed: true }], pullRequests: [] }] },
  }
}

it('keeps the approved build alive past the ordinary browser timeout and lets the user collapse it', async () => {
  const data = movieStudio()
  const refresh = vi.fn()
  let finish!: (response: Response) => void
  const pending = new Promise<Response>(resolve => { finish = resolve })
  const timeout = vi.spyOn(AbortSignal, 'timeout')
  const fetch = vi.fn().mockResolvedValueOnce(Response.json({
    plan: { coreInstance: 'new', participants: [{ id: 'studio', name: 'Movie Studio', kind: 'app', selected: true }] },
    planDigest: 'new-digest', consequences: [],
  })).mockReturnValueOnce(pending)
  vi.stubGlobal('fetch', fetch)
  render(<WorkspaceSwitch data={data} refresh={refresh} />)
  fireEvent.click(button('Продолжить переключение'))
  fireEvent.click(await screen.findByRole('button', { name: 'Переключить' }))
  expect(timeout.mock.calls.at(-1)?.[0]).toBeGreaterThan(90_000)
  timeout.mockRestore()
  expect(JSON.parse(fetch.mock.calls[1][1].body).requestId).not.toBe('old')
  fireEvent.click(button('Свернуть'))
  expect(disabled(button('Идёт подготовка'))).toBe(true)
  expect(fetch.mock.calls[1][1].signal.aborted).toBe(false)
  finish(Response.json({ ok: true }))
  await waitFor(() => expect(refresh).toHaveBeenCalledOnce())
  expect(fetch).toHaveBeenCalledTimes(2)
})

it('recovers in-flight progress and prefers the actual app selection over a released preparation', () => {
  const data = movieStudio()
  const { rerender } = render(<WorkspaceSwitch data={{ ...data, activationPending: true }} refresh={vi.fn()} />)
  expect(disabled(button('Идёт подготовка'))).toBe(true)
  expect(screen.queryByText('Preparation failed')).toBeNull()
  data.detail!.worktrees[0].consumers = [{ kind: 'source-selection', reference: 'studio' }]
  rerender(<WorkspaceSwitch data={data} refresh={vi.fn()} />)
  expect(screen.getByText('Эта область')).toBeTruthy()
  expect(screen.queryByText('Продолжить переключение')).toBeNull()
  expect(screen.queryByText('Вернуть все обратно')).toBeNull()
  data.activations.push({ id: 'active', phase: 'active', apps: ['studio'] })
  rerender(<WorkspaceSwitch data={data} refresh={vi.fn()} />)
  fireEvent.click(button('Вернуть все обратно'))
  expect(screen.getByText('Вернуть компоненты?')).toBeTruthy()
})
