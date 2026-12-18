// @vitest-environment jsdom
import { chooseOption } from './controls'
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { Preferences } from '../src/Settings'
import { Diagnostics } from '../src/Diagnostics'

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

const catalog = {
  profiles: [{ id: 'p', name: 'Проверка', connectionId: 'c', model: 'm', effort: null, instructions: '', mcpLaunch: false }],
  connections: [{ id: 'c', provider: 'Test', name: 'Local', models: [{ id: 'm', name: 'Test', efforts: [] }] }],
}

it('grants direct MCP launches per connection without changing a profile or the run limit', async () => {
  const [first] = catalog.connections
  const connections = [
    { ...first, appId: 'legacy.codex' }, { ...first, id: 'new', appId: 'haas.codex' },
    { ...first, id: 'off', ready: false, name: 'Offline', models: [] },
  ]
  const bodies: unknown[] = []
  let grants: { connectionId: string; bindingRevision: string }[] = []
  vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
    if (url === '/api/settings' && init.method === 'GET') return Response.json({ maxRuns: 4, instructions: '' })
    if (url !== '/api/settings/mcp-connections') throw new Error('Unexpected request')
    if (init.method === 'PUT') {
      const body = JSON.parse(String(init.body))
      bodies.push(body)
      grants = body.enabled ? [{ connectionId: body.connectionId, bindingRevision: 'current' }] : []
    }
    return Response.json({ connections: grants })
  })
  render(<Preferences catalog={{ ...catalog, connections }} refresh={() => {}} close={() => {}} section="runs" />)
  const pick = (app: string) => screen.getByRole('checkbox', { name: new RegExp(app) })
  await screen.findByText(/haas.codex/)
  expect(pick('legacy.codex').getAttribute('aria-checked')).toBe('false')
  expect(pick('haas.codex').getAttribute('aria-checked')).toBe('false')
  expect(pick('Offline').hasAttribute('disabled')).toBe(true)
  fireEvent.click(pick('haas.codex'))
  await waitFor(() => expect(pick('haas.codex').getAttribute('aria-checked')).toBe('true'))
  expect(pick('legacy.codex').getAttribute('aria-checked')).toBe('false')
  fireEvent.click(pick('haas.codex'))
  await waitFor(() => expect(pick('haas.codex').getAttribute('aria-checked')).toBe('false'))
  expect(bodies).toEqual([
    { connectionId: 'new', enabled: true },
    { connectionId: 'new', enabled: false, bindingRevision: 'current' },
  ])
})

it('lets the owner revoke a vanished connection and reconciles a stale binding after a conflict', async () => {
  const connectionId = 'a'.repeat(64)
  const bodies: unknown[] = []
  vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
    if (url === '/api/settings') return Response.json({ maxRuns: 4, instructions: '' })
    if (init.method === 'PUT') {
      bodies.push(JSON.parse(String(init.body)))
      if (bodies.length === 1) return Response.json({ error: 'Доступ изменился' }, { status: 409 })
      return Response.json({ connections: [] })
    }
    return Response.json({ connections: [{ connectionId, bindingRevision: bodies.length ? 'latest' : 'old' }] })
  })
  const refresh = vi.fn()
  render(<Preferences catalog={{ profiles: [], connections: [] }} refresh={() => {}} close={() => {}}
    section="runs" refreshConnections={refresh} />)
  const revoke = await screen.findByRole('checkbox', { name: /Подключение a{12}/ })
  expect(revoke.getAttribute('aria-checked')).toBe('true')
  fireEvent.click(revoke)
  await waitFor(() => expect(refresh).toHaveBeenCalled())
  fireEvent.click(await screen.findByRole('checkbox', { name: /Подключение a{12}/ }))
  await waitFor(() => expect(screen.queryByRole('checkbox')).toBeNull())
  expect(bodies).toEqual([
    { connectionId, enabled: false, bindingRevision: 'old' },
    { connectionId, enabled: false, bindingRevision: 'latest' },
  ])
})

it('keeps unsaved instructions separate from the run limit and preserves the saved limit', async () => {
  const bodies: unknown[] = []
  vi.stubGlobal('fetch', async (_url: string, init: RequestInit) => {
    if (init.method === 'PUT') bodies.push(JSON.parse(String(init.body)))
    return Response.json({ maxRuns: 3, instructions: 'Исходный текст' })
  })
  render(<Preferences catalog={catalog} refresh={() => {}} close={() => {}} section="instructions" running={2} />)
  fireEvent.change(await screen.findByLabelText('Общие инструкции для агентов'), { target: { value: 'Новый текст' } })
  fireEvent.click(screen.getByText('Запуски'))
  fireEvent.change(screen.getByLabelText('Одновременные запуски'), { target: { value: '4' } })
  fireEvent.click(screen.getByText('Сохранить'))
  await screen.findByText('Сейчас работают 2 из 4')
  fireEvent.click(screen.getByRole('button', { name: 'Общие инструкции' }))
  fireEvent.click(screen.getByText('Сохранить'))
  await waitFor(() => expect(bodies).toEqual([
    { maxRuns: 4, instructions: 'Исходный текст' },
    { maxRuns: 4, instructions: 'Новый текст' },
  ]))
})

it('lets the user clear the default workspace instructions without restoring them on save', async () => {
  const instructions = 'Перед изменением кода создайте рабочую область для текущего чата.'
  const bodies: unknown[] = []
  vi.stubGlobal('fetch', async (_url: string, init: RequestInit) => {
    if (init.method === 'PUT') bodies.push(JSON.parse(String(init.body)))
    return Response.json({ maxRuns: 4, instructions })
  })
  render(<Preferences catalog={catalog} refresh={() => {}} close={() => {}} section="instructions" />)
  const field = await screen.findByLabelText<HTMLTextAreaElement>('Общие инструкции для агентов')
  expect(field.value).toBe(instructions)
  fireEvent.change(field, { target: { value: '' } })
  fireEvent.click(screen.getByText('Сохранить'))
  await waitFor(() => expect(bodies).toEqual([{ maxRuns: 4, instructions: '' }]))
  expect(field.value).toBe('')
})

it('offers a manual profile for analysis and only drafts aggregate diagnostics, without payload lookups', async () => {
  const request = vi.fn(async () => Response.json({
    title: 'Проверка памяти',
    turns: [{ id: 'turn', input: 20, output: 100, calls: [
      { id: 11, name: 'read_file', signature: 'same', output: 20, state: 'failed' },
      { id: 12, name: 'read_file', signature: 'same', output: 40, state: 'completed', truncated: true },
    ] }],
  }))
  vi.stubGlobal('fetch', request)
  const open = vi.fn()
  render(<Diagnostics catalog={catalog} onAnalyze={open} chatId="chat" />)
  fireEvent.click(await screen.findByRole('button', { name: 'Анализ профилем' }))
  await chooseOption('Профиль', 'Проверка')
  fireEvent.change(screen.getByLabelText('Задание'), { target: { value: 'Проверь расход' } })
  expect(open).not.toHaveBeenCalled()
  fireEvent.click(screen.getByRole('button', { name: 'Открыть черновик' }))
  expect(open).toHaveBeenCalledWith('p', expect.stringContaining('Проверь расход'))
  expect(open.mock.calls[0][1]).toContain('"read_file" — 2 / 1 / 1 / 1')
  expect(request).toHaveBeenCalledTimes(1)
})
