// @vitest-environment jsdom
import { chooseOption } from './controls'
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { McpCatalog, McpBadge, type Target, type Tool } from '../src/McpCatalog'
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

const notes: Target & { tools: Tool[] } = {
  id: 'notes', key: 'main', name: 'Заметки', identity: 'notes-1', ready: true, tools: [
    { name: 'read', mode: 'run', definition: 'aa', group: 'Каталог', description: 'Загрузить документ' },
    { name: 'edit', mode: 'ask', definition: 'bb', group: 'Каталог' },
    { name: 'add', mode: 'disabled', definition: 'cc', group: 'Каталог', isNew: true },
    { name: 'delete', mode: 'disabled', definition: 'dd', group: 'Каталог' },
  ],
}
const mcp = { targets: [notes], revision: 'r1', policy: { default: 'ask', targets: {} } }
const review = { id: 'approval-1', approvalUrl: 'https://core.invalid/install/confirm/approval-1' }

function mount() {
  vi.stubGlobal('open', () => null)
  render(<McpCatalog user="user" open={() => {}}><McpBadge /><McpSettings /></McpCatalog>)
}

it('counts live grants while staging only actual changes, including explicit disabled for new tools', async () => {
  const calls = mock({ mcp, 'mcp/access': review })
  mount()
  expect(await screen.findByText('Включено 2 из 4')).toBeTruthy()
  expect(screen.getByTitle('Новые инструменты MCP · 1')).toBeTruthy()
  expect(screen.queryByLabelText('По умолчанию')).toBeNull()
  fireEvent.click(screen.getByRole('button', { name: 'Отключено 2' }))
  expect(screen.getByText('Новый')).toBeTruthy()
  await chooseOption('Доступ для найденных инструментов', 'Отключить')
  await chooseOption('Доступ · delete', 'Спрашивать')
  fireEvent.click(screen.getByText('Сохранить · 2'))
  const link = await screen.findByText('Открыть Core')
  expect(link.getAttribute('href')).toEqual(review.approvalUrl)
  expect(calls).toEqual([{ method: 'POST', path: 'mcp/access', body: { requestId: expect.any(String), changes: [
    { targetId: 'notes', key: 'main', name: 'add', digest: 'cc', mode: 'disabled' },
    { targetId: 'notes', key: 'main', name: 'delete', digest: 'dd', mode: 'ask' },
  ] } }])
  expect(screen.getByText('Включено 2 из 4')).toBeTruthy()
  expect((screen.getByLabelText('Доступ · delete') as HTMLButtonElement).disabled).toBe(true)
})

it.each(['succeeded', 'denied', 'failed'])('refetches Core state after approval result %s', async status => {
  const data = { mcp, 'mcp/access': review, 'mcp/access/approval-1': { status } }
  mock(data)
  mount()
  fireEvent.click(await screen.findByRole('button', { name: 'Новые 1' }))
  await chooseOption('Доступ · add', 'Разрешить')
  fireEvent.click(screen.getByText('Сохранить · 1'))
  await screen.findByText('Открыть Core')
  if (status === 'succeeded') data.mcp = { ...mcp, targets: [{ ...notes,
    tools: notes.tools.map(t => t.name === 'add' ? { ...t, mode: 'run', isNew: false } : t),
  }] }
  fireEvent.focus(window)
  await waitFor(() => expect(screen.queryByText('Открыть Core')).toBeNull())
  if (status === 'succeeded') {
    expect(await screen.findByText('Включено 3 из 4')).toBeTruthy()
    expect(screen.queryByTitle('Новые инструменты MCP · 1')).toBeNull()
  } else {
    expect(screen.getByText('Включено 2 из 4')).toBeTruthy()
    expect(screen.getByText('Новый')).toBeTruthy()
  }
})

it('searches descriptions and blocks a draft if a definition changes before submission', async () => {
  const data = { mcp }
  mock(data)
  mount()
  fireEvent.change(await screen.findByLabelText('Поиск инструментов'), { target: { value: 'документ' } })
  expect(screen.queryByText('edit')).toBeNull()
  await chooseOption('Доступ · read', 'Спрашивать')
  data.mcp = { ...mcp, targets: [{ ...notes, tools: notes.tools.map(t => ({ ...t, definition: t.definition + '2' })) }] }
  fireEvent.click(screen.getByLabelText('Обновить каталог'))
  expect(await screen.findByText(/Каталог изменился/)).toBeTruthy()
  expect((screen.getByText('Сохранить · 1') as HTMLButtonElement).disabled).toBe(true)
})

it.each(['Достигнут лимит в 16 источников на запуск.', 'Список инструментов не помещается в запрос к Core.'])(
  'keeps loaded tools editable when the agent skips a source (%s)', async limit => {
    const calls = mock({ mcp: { ...mcp, targets: [{ ...notes, limit }] }, 'mcp/access': review })
    mount()
    expect(await screen.findByText(limit)).toBeTruthy()
    expect(screen.queryByText('Нет данных')).toBeNull()
    expect(screen.getByText('Включено 2 из 4')).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: 'Разрешено 1' }))
    await chooseOption('Доступ · read', 'Отключить')
    fireEvent.click(screen.getByRole('button', { name: 'Новые 1' }))
    await chooseOption('Доступ для найденных инструментов', 'Отключить')
    fireEvent.click(screen.getByText('Сохранить · 2'))
    await screen.findByText('Открыть Core')
    expect(calls[0].body).toMatchObject({ changes: [
      { targetId: 'notes', key: 'main', name: 'read', digest: 'aa', mode: 'disabled' },
      { targetId: 'notes', key: 'main', name: 'add', digest: 'cc', mode: 'disabled' },
    ] })
  })

it('keeps unavailable MCP sources out of bulk changes and saves only delegation locally', async () => {
  const local = { ...notes, id: 'harness:delegation', identity: 'local', tools: [
    { name: 'subagent_spawn', group: 'Делегирование', definition: 'abc' },
  ] }
  const calls = mock({ mcp: { ...mcp, targets: [notes, local, { ...notes, id: 'offline', ready: false }] } })
  mount()
  expect(await screen.findByText('Включено 2 из 4')).toBeTruthy()
  expect(screen.getByText('Нет данных')).toBeTruthy()
  fireEvent.click(screen.getByText('Разрешить делегирование'))
  await chooseOption('Доступ · subagent_spawn', 'Разрешить')
  fireEvent.click(screen.getByText('Сохранить в Harness'))
  await waitFor(() => expect(calls).toEqual([{ method: 'PUT', path: 'mcp', body: { revision: 'r1', policy: {
    default: 'ask', targets: { 'harness:delegation': { enabled: true, identity: 'local',
      rules: { subagent_spawn: { definition: 'abc', mode: 'run' } } } },
  } } }]))
})

it('keeps profile management separate from delegation and starts every profile tool in Ask mode', async () => {
  const delegation = { enabled: true, identity: 'local', rules: {} }
  const profileTools = ['profile_list', 'profile_options', 'skill_list', 'profile_create', 'profile_edit'].map(name =>
    ({ name, group: 'Профили', definition: name + '-hash' }))
  const calls = mock({ mcp: { revision: 'r1', policy: { default: 'run', targets: { 'harness:delegation': delegation } },
    targets: [notes, { ...notes, id: 'harness:delegation', identity: 'local', tools: [] },
      { ...notes, id: 'harness:profiles', identity: 'profiles', tools: profileTools }] } })
  mount()
  expect(await screen.findByText('Включено 2 из 4')).toBeTruthy()
  const enable = screen.getByRole('checkbox', { name: 'Разрешить управление профилями через MCP' })
  expect(enable.getAttribute('aria-checked')).toBe('false')
  fireEvent.click(enable)
  for (const { name } of profileTools) expect(screen.getByLabelText('Доступ · ' + name).textContent).toBe('Спрашивать')
  await chooseOption('Доступ · profile_edit', 'Отключить')
  fireEvent.click(screen.getByText('Сохранить в Harness'))
  await waitFor(() => expect(calls).toEqual([{ method: 'PUT', path: 'mcp', body: { revision: 'r1', policy: {
    default: 'run', targets: { 'harness:delegation': delegation, 'harness:profiles': {
      enabled: true, identity: 'profiles', rules: Object.fromEntries(profileTools.map(({ name, definition }) =>
        [name, { definition, mode: name === 'profile_edit' ? 'disabled' : 'ask' }])),
    } },
  } } }]))
})

it('preserves local restrictions and requires a fresh choice after reinstall', async () => {
  const local = { ...notes, id: 'harness:delegation', identity: 'new', tools: [
    { name: 'subagent_spawn', group: 'Делегирование', definition: 'aa' },
    { name: 'subagent_status', group: 'Делегирование', definition: 'bb' },
  ] }
  mock({ mcp: { ...mcp, targets: [local], policy: { default: 'run', targets: {
    'harness:delegation': { enabled: true, identity: 'old', rules: {
      subagent_spawn: { mode: 'disabled', definition: 'aa' },
      subagent_status: { mode: 'run', definition: 'bb' },
    } },
  } } } })
  mount()
  const enable = await screen.findByRole('checkbox', { name: 'Разрешить делегирование' })
  expect(enable.getAttribute('aria-checked')).toBe('false')
  fireEvent.click(enable)
  expect(screen.getByLabelText('Доступ · subagent_spawn').textContent).toBe('Отключить')
  expect(screen.getByLabelText('Доступ · subagent_status').textContent).toBe('Спрашивать')
})

const skills = ['review', 'performance'].map(name => ({ name, id: name, description: 'Check ' + name, path: name, sourceKind: 'git' }))

it('selects multiple skills for a profile without enabling MCP launch', async () => {
  const calls = mock({ skills: { skills }, settings: { maxRuns: 4, instructions: '' } })
  const catalog = { profiles: [], connections: [{ id: 'c', provider: 'Test', name: 'A', models: [{ id: 'm', name: 'M', efforts: [] }] }] }
  render(<Preferences catalog={catalog} refresh={() => {}} close={() => {}} />)
  fireEvent.click(screen.getByText('Создать'))
  fireEvent.change(screen.getByLabelText('Название профиля'), { target: { value: 'Review' } })
  fireEvent.click(screen.getByText('Дополнительные навыки · 0'))
  fireEvent.click(await screen.findByText('review'))
  fireEvent.click(screen.getByText('performance'))
  fireEvent.click(screen.getByText('Сохранить'))
  await waitFor(() => expect(calls[0]).toMatchObject({ path: 'profiles', body: { name: 'Review', mcpLaunch: false, skillIds: ['review', 'performance'] } }))
})

it('preserves a profile draft on refresh and requires a reload before saving a newer revision', async () => {
  const calls = mock({})
  const profile = { id: 'p', revision: 1, name: 'Test', connectionId: 'c', model: 'm', effort: null,
    instructions: 'Initial', mcpLaunch: true, mcpEdit: true }
  const connections = [{ id: 'c', provider: 'Test', name: 'A', models: [{ id: 'm', name: 'M', efforts: [] }] }]
  const view = (p: typeof profile) => <Preferences catalog={{ profiles: [p], connections }} refresh={() => {}} close={() => {}} />
  const { rerender } = render(view(profile))
  const instructions = () => screen.getByLabelText<HTMLInputElement>('Инструкции профиля')
  rerender(view({ ...profile, revision: 2, instructions: 'Updated' }))
  expect(instructions().value).toBe('Updated')
  fireEvent.change(instructions(), { target: { value: 'Draft' } })
  rerender(view({ ...profile, revision: 3, instructions: 'Agent edit', mcpLaunch: false }))
  expect(instructions().value).toBe('Draft')
  expect(screen.getByText('Сохранить').hasAttribute('disabled')).toBe(true)
  fireEvent.submit(instructions().form!)
  expect(calls).toHaveLength(0)
  fireEvent.click(screen.getByText('Загрузить новую версию'))
  expect(instructions().value).toBe('Agent edit')
  fireEvent.change(instructions(), { target: { value: 'Reviewed' } })
  fireEvent.click(screen.getByText('Сохранить'))
  await waitFor(() => expect(calls[0]).toMatchObject({ method: 'PUT', body: {
    instructions: 'Reviewed', expectedRevision: 3, mcpLaunch: false,
  } }))
})

it('keeps the Core platform skill mandatory and saves only optional choices from a legacy profile', async () => {
  const platform = { id: 'platform', name: 'hosty-platform', sourceKind: 'core', introductionPath: 'references/introduction.md', description: 'Core guidance' }
  const other = { ...platform, id: 'other', sourceKind: 'git', description: 'Git copy' }
  const calls = mock({ skills: { skills: [platform, ...skills, other] } })
  const profile = { id: 'p', name: 'Test', connectionId: 'c', model: 'm', effort: null, instructions: '', mcpLaunch: false, skillIds: ['platform', 'review'] }
  const catalog = { profiles: [profile], connections: [{ id: 'c', provider: 'Test', name: 'A', models: [{ id: 'm', name: 'M', efforts: [] }] }] }
  render(<Preferences catalog={catalog} refresh={() => {}} close={() => {}} />)
  fireEvent.click(await screen.findByText('Дополнительные навыки · 1'))
  const required = screen.getByRole('checkbox', { name: /Core guidance/ })
  expect(required.hasAttribute('disabled')).toBe(true)
  expect(required.getAttribute('aria-checked')).toBe('true')
  expect(screen.queryByText(/После смены навыков/)).toBeNull()
  fireEvent.change(screen.getByLabelText('Название профиля'), { target: { value: 'Renamed' } })
  fireEvent.click(screen.getByText('Сохранить'))
  await waitFor(() => expect(calls[0]).toMatchObject({ body: { name: 'Renamed', skillIds: ['platform', 'review'] } }))
  fireEvent.click(screen.getByRole('checkbox', { name: /Git copy/ }))
  expect(screen.getByText('Дополнительные навыки · 2')).toBeTruthy()
  fireEvent.click(screen.getByText('Сохранить'))
  await waitFor(() => expect(calls[1]).toMatchObject({ path: 'profiles/p', method: 'PUT', body: { skillIds: ['review', 'other'] } }))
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
