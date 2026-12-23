// @vitest-environment jsdom
import { useState } from 'react'
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import './controls'
import { AreaMenu, ManageArea, type AreaAction } from '../src/WorkspaceActions'
import type { Workspace } from '../src/workspaces'

const area: Workspace = { id: 'w', title: 'Панель', coreId: 'core', pinned: false, completed: false, updatedAt: '' }

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

async function select(item: string, response: unknown, workspace = area) {
  const update = vi.fn()
  const done = vi.fn()
  const fetch = vi.fn().mockResolvedValueOnce(Response.json(response)).mockResolvedValue(Response.json({ ok: true }))
  vi.stubGlobal('fetch', fetch)
  function Actions() {
    const [action, manage] = useState<AreaAction | null>(null)
    return <>
      <AreaMenu area={workspace} controls={{ manage, update, open: vi.fn(), start: vi.fn() }} />
      {action && <ManageArea action={action} areas={[workspace]} chats={[]} close={() => manage(null)}
        done={done} deleted={done} />}
    </>
  }
  render(<Actions />)
  fireEvent.keyDown(screen.getByRole('button', { name: 'Действия · Панель' }), { key: 'Enter' })
  fireEvent.click(await screen.findByRole('menuitem', { name: item }))
  return { update, fetch, done }
}

it('blocks completion with open steps without issuing a mutation', async () => {
  const steps = ['completed', 'skipped', 'in_progress', 'blocked', 'waiting_for_input'].map(status => ({ status }))
  const { update, fetch, done } = await select('Завершить', { progress: { steps } })
  const notice = await screen.findByRole('alert')
  expect(notice.textContent).toContain('Осталось шагов — 3')
  expect(notice.textContent).toContain('ответа — 2')
  expect(update).not.toHaveBeenCalled()
  expect(fetch).toHaveBeenCalledTimes(1)
  expect(fetch).toHaveBeenCalledWith('/api/workspaces/w/progress', expect.objectContaining({ method: 'GET' }))
  expect(screen.queryByRole('button', { name: 'Завершить область' })).toBeNull()
  expect(done).not.toHaveBeenCalled()
})

it('allows cancelling when all steps are accounted for but the plan is still open', async () => {
  const { update, fetch } = await select('Завершить', { progress: { steps: [{ status: 'completed' }] } })
  expect((await screen.findByRole('alert')).textContent).toContain('План ещё не закрыт')
  fireEvent.click(screen.getByRole('button', { name: 'Понятно' }))
  expect(update).not.toHaveBeenCalled()
  expect(fetch).toHaveBeenCalledTimes(1)
})

it.each([null, { completedAt: '2026-01-01', steps: [] }])('keeps one-click completion without an open plan (%j)', async progress => {
  const { update } = await select('Завершить', { progress })
  await waitFor(() => expect(update).toHaveBeenCalledWith(area, { completed: true }))
  expect(screen.queryByRole('dialog')).toBeNull()
})

it('keeps local workspaces independent of the Core endpoint', async () => {
  const workspace = { ...area, coreId: undefined }
  const { update, fetch } = await select('Завершить', {}, workspace)
  expect(update).toHaveBeenCalledWith(workspace, { completed: true })
  expect(fetch).not.toHaveBeenCalled()
})

it('does not request progress when reopening a workspace', async () => {
  const workspace = { ...area, completed: true }
  const { update, fetch } = await select('Открыть заново', {}, workspace)
  expect(update).toHaveBeenCalledWith(workspace, { completed: false })
  expect(fetch).not.toHaveBeenCalled()
})

it('blocks completion if progress could not be verified', async () => {
  const { done } = await select('Завершить', null)
  expect((await screen.findByRole('alert')).textContent).toContain('Не удалось проверить план')
  expect(screen.queryByRole('button', { name: 'Завершить область' })).toBeNull()
  expect(done).not.toHaveBeenCalled()
})

it('reports failed cleanup immediately and retries with the original request', async () => {
  const { fetch, done } = await select('Удалить', { requestId: 'original' })
  const remove = await screen.findByRole('button', { name: 'Удалить' })
  fetch.mockResolvedValueOnce(Response.json({ ok: false, state: 'pending', error: 'Файл занят' }))
  fireEvent.click(remove)
  expect((await screen.findByRole('alert')).textContent).toContain('Файл занят')
  expect(done).not.toHaveBeenCalled()
  fireEvent.click(screen.getByRole('button', { name: 'Повторить удаление' }))
  await waitFor(() => expect(done).toHaveBeenCalledOnce())
  expect(fetch).toHaveBeenCalledTimes(3)
  expect(fetch.mock.calls[2][1].body).toBe(fetch.mock.calls[1][1].body)
  expect(JSON.parse(fetch.mock.calls[2][1].body).requestId).toBe('original')
})

it('displays the structured deletion warning once, retaining other warnings and blockers', async () => {
  const message = 'Workspace progress is unfinished.'
  const { fetch } = await select('Удалить', { progressWarning: { remainingSteps: 2, blockedSteps: 1, message },
    warnings: [message, 'Дополнительное предупреждение'], blockers: ['Препятствие'] })
  expect((await screen.findByRole('alert')).textContent).toContain('Осталось шагов — 2')
  expect(screen.queryByText(message)).toBeNull()
  expect(screen.getByText('Дополнительное предупреждение')).toBeTruthy()
  expect(screen.getByText('Препятствие')).toBeTruthy()
  expect(screen.getByRole('button', { name: 'Удалить' }).hasAttribute('disabled')).toBe(false)
  expect(fetch).toHaveBeenCalledTimes(1)
})

it('does not describe unreadable progress as a fully checked plan when deleting', async () => {
  const message = 'Workspace progress is unavailable. Check for unfinished work before continuing.'
  await select('Удалить', { progressWarning: { remainingSteps: 0, blockedSteps: 0, message }, warnings: [message] })
  expect((await screen.findByRole('alert')).textContent).toContain('Не удалось проверить план')
  expect(screen.queryByText(message)).toBeNull()
})
