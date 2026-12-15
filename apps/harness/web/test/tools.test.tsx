// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { McpSettings } from '../src/McpSettings'
import { SkillLibrary } from '../src/Skills'
import { Preferences } from '../src/Settings'

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

function mock(data: Record<string, unknown>) {
  const calls: { path: string; method: string; body: unknown }[] = []
  vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
    const path = url.replace('/api/', '')
    if (init.method !== 'GET') calls.push({ path, method: String(init.method), body: init.body && JSON.parse(String(init.body)) })
    return Response.json(data[path] ?? {})
  })
  return calls
}

const mcp = {
  directory: 'directory-1', revision: 'r1',
  providers: [{ name: 'Codex', core: true, apps: true }, { name: 'Limited', core: false, apps: false }],
  policy: { default: 'ask', targets: {
    notes: { enabled: true, identity: 'notes-1', rules: {
      edit: { mode: 'run', definition: 'old' }, delete: { mode: 'disabled', definition: 'v1' },
    } },
  } },
  targets: [{ id: 'notes', name: 'Notes', identity: 'notes-1', ready: true, offered: true, denied: ['search'],
    tools: ['read', 'edit', 'delete', 'search'].map(name => ({ name, description: name + ' notes', group: 'Notes API', definition: 'v1' })) }],
}

it('counts effective MCP permissions, rechecks changed definitions and keeps explicit exceptions', async () => {
  const calls = mock({ mcp })
  render(<McpSettings />)
  await screen.findByText('Включено 2 из 4')
  expect(screen.getByRole('button', { name: 'Спрашивать 2' })).toBeTruthy()
  fireEvent.change(screen.getByLabelText('По умолчанию'), { target: { value: 'run' } })
  expect(screen.getByRole('button', { name: 'Разрешено 1' })).toBeTruthy()
  fireEvent.change(screen.getByRole('searchbox'), { target: { value: 'edit' } })
  expect(screen.queryByText('delete')).toBeNull()
  expect(screen.getByText(/Нужна повторная проверка/)).toBeTruthy()
  fireEvent.change(screen.getByLabelText('Доступ · edit'), { target: { value: 'run' } })
  expect(screen.queryByText(/Нужна повторная проверка/)).toBeNull()
  fireEvent.click(screen.getByText('Сохранить'))
  await waitFor(() => expect(calls).toHaveLength(1))
  expect(calls[0]).toMatchObject({ method: 'PUT', path: 'mcp', body: { revision: 'r1', policy: {
    default: 'run', targets: { notes: { rules: {
      edit: { mode: 'run', definition: 'v1' }, delete: { mode: 'disabled', definition: 'v1' },
    } } },
  } } })
})

it('never counts denied tools, missing grants or unsupported providers as enabled', async () => {
  const calls = mock({ mcp, 'mcp/access': { approvalUrl: 'https://shell.invalid/review' } })
  render(<McpSettings />)
  await screen.findByText('Включено 2 из 4')
  fireEvent.change(screen.getByLabelText(/Доступность для/), { target: { value: '1' } })
  expect(screen.getByText('Включено 0 из 4')).toBeTruthy()
  fireEvent.click(screen.getByText('Отключено 4'))
  expect(screen.queryByLabelText('Доступ · search')).toBeNull()
  fireEvent.click(screen.getByText('Запросить доступ'))
  await screen.findByText('Подтвердить в Core')
  expect(calls[0].body).toEqual({ directory: 'directory-1', id: 'notes', tool: 'search' })
  expect(screen.getByText('Включено 0 из 4')).toBeTruthy()
})

const skills = ['review', 'performance'].map(name => ({ name, id: name, description: 'Check ' + name, path: name, sourceKind: 'git' }))

it('selects multiple skills for a profile without enabling MCP launch', async () => {
  const calls = mock({ skills: { skills }, settings: { maxRuns: 4, instructions: '' } })
  const catalog = { profiles: [], connections: [{ id: 'c', provider: 'Test', name: 'A', models: [{ id: 'm', name: 'M', efforts: [] }] }] }
  render(<Preferences catalog={catalog} refresh={() => {}} close={() => {}} />)
  fireEvent.click(screen.getByText('Создать'))
  fireEvent.change(screen.getByLabelText('Название профиля'), { target: { value: 'Review' } })
  fireEvent.click(screen.getByText('Навыки · 0'))
  fireEvent.click(await screen.findByText('review'))
  fireEvent.click(screen.getByText('performance'))
  fireEvent.click(screen.getByText('Сохранить'))
  await waitFor(() => expect(calls[0]).toMatchObject({ path: 'profiles', body: { name: 'Review', mcpLaunch: false, skillIds: ['review', 'performance'] } }))
})

it('installs only selected packages from the reviewed git commit', async () => {
  const calls = mock({ skills: { skills: [] }, 'skills/discover': { commit: 'abc', skills } })
  render(<SkillLibrary />)
  fireEvent.click(screen.getByText('Добавить'))
  fireEvent.change(screen.getByLabelText('Репозиторий'), { target: { value: 'https://example.org/repo' } })
  fireEvent.click(screen.getByText('Найти навыки'))
  fireEvent.click(await screen.findByText('review'))
  fireEvent.click(screen.getByText('Установить · 1'))
  await waitFor(() => expect(calls[1]).toEqual({
    path: 'skills/install', method: 'POST', body: { source: calls[0].body, commit: 'abc', paths: ['review'] },
  }))
})
