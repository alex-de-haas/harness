// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { Composer, draftKey } from '../src/Composer'
import { read } from '../src/api'
import type { History, Profile } from '../src/model'

afterEach(() => {
  cleanup()
  sessionStorage.clear()
  vi.unstubAllGlobals()
})

function renderQueue(removed = false) {
  const target = { connectionId: 'target', profileId: null, model: 'one', effort: null }
  const history: History = {
    chat: { ...target, id: 'chat', title: 'chat', status: 'running', updatedAt: '' },
    messages: [], queue: [
      { ...target, id: 'first', text: 'Оставить в очереди', reason: '', editable: false },
      {
        ...target, id: 'second', text: 'Сверь @shell', reason: '', editable: true, freshSession: true, context: 'last',
        appIds: ['shell'], files: [{ id: 'file', name: 'plan.txt', sizeBytes: 4, mediaType: 'text/plain' }],
        profileId: 'profile', model: 'two',
      },
    ],
  }
  if (removed) history.queue.pop()
  const completed = vi.fn()
  render(<Composer user="user" history={history} incoming="" completed={completed} consume={vi.fn()}
    inspect={vi.fn()} openSettings={vi.fn()} refreshCatalog={vi.fn()} catalog={{
      profiles: [{ ...target, id: 'profile', name: 'Тест', model: 'two', mcpLaunch: false, instructions: '' }],
      connections: [{ id: 'target', name: 'Test', provider: 'Test', models: ['one', 'two'].map(id => ({ id, name: id, efforts: [] })) }],
    }} />)
  return {
    completed,
    get edit() { return screen.getByRole('button', { name: 'Редактировать сообщение 2' }) },
    field: screen.getByRole('textbox', { name: 'Сообщение' }) as HTMLTextAreaElement,
  }
}

it('takes only the chosen item, retries a lost receipt and sends edited inputs as a new request', async () => {
  const fetcher = vi.fn(async (_url: string, _init: RequestInit) => Response.json({ ok: true }))
    .mockRejectedValueOnce(new Error('lost receipt'))
  vi.stubGlobal('fetch', fetcher)
  const { completed, edit, field } = renderQueue()
  expect(screen.queryByRole('button', { name: 'Редактировать сообщение 1' })).toBeNull()
  fireEvent.click(edit)
  await waitFor(() => expect(completed).toHaveBeenCalledOnce())
  expect(fetcher).toHaveBeenCalledTimes(2)
  const [url, init] = fetcher.mock.calls[0]
  expect(url).toBe('/api/chats/chat/queue/second/edit')
  expect(init.method).toBe('POST')
  expect(fetcher.mock.calls[1][1].body).toBe(init.body)
  expect(screen.getByText('Оставить в очереди')).toBeTruthy()
  expect(screen.queryByText('Сверь @shell', { selector: 'p' })).toBeNull()
  expect(field.value).toBe('Сверь @shell')
  expect(screen.getByText('plan.txt')).toBeTruthy()
  expect(screen.getByTitle('Контекст приложения · shell')).toBeTruthy()
  fireEvent.change(field, { target: { value: 'Сверь @shell заново' } })
  fireEvent.click(screen.getByRole('button', { name: 'Отправить' }))
  await waitFor(() => expect(completed).toHaveBeenCalledTimes(2))
  const [sendPath, send] = fetcher.mock.calls[2]
  expect(sendPath).toBe('/api/chats/chat/messages')
  const body = JSON.parse(String(send.body))
  expect(body.requestId).not.toBe(JSON.parse(String(init.body)).requestId)
  expect(body).toMatchObject({
    text: 'Сверь @shell заново', profileId: 'profile', model: 'two', freshSession: true, context: 'last',
    fileIds: ['file'], appIds: ['shell'],
  })
})

it('persists the edit before sending and replays the same request after two lost responses and reload', async () => {
  const stored = () => JSON.parse(read(draftKey('user', 'chat')) ?? 'null')
  let first: unknown
  const fetcher = vi.fn(async (_url: string, _init: RequestInit) => {
    first ??= stored()
    throw new Error('offline')
  })
  vi.stubGlobal('fetch', fetcher)
  const { completed, edit, field } = renderQueue()
  fireEvent.click(edit)
  await waitFor(() => expect(completed).toHaveBeenCalledOnce())
  expect(fetcher).toHaveBeenCalledTimes(2)
  const [url, init] = fetcher.mock.calls[0]
  expect(first).toMatchObject({ pendingEdit: {
    requestId: JSON.parse(String(init.body)).requestId,
    item: { id: 'second', text: 'Сверь @shell', files: [{ id: 'file' }], appIds: ['shell'] },
  } })
  expect(stored()).toEqual(first)
  expect(field.readOnly).toBe(true)
  cleanup()
  const replay = vi.fn(async (_url: string, _init: RequestInit) => Response.json({ ok: true }))
  vi.stubGlobal('fetch', replay)
  const reopened = renderQueue(true)
  await waitFor(() => expect(reopened.field.value).toBe('Сверь @shell'))
  expect(replay).toHaveBeenCalledOnce()
  expect(replay.mock.calls[0][0]).toBe(url)
  expect(replay.mock.calls[0][1].body).toBe(init.body)
  expect(screen.getByText('plan.txt')).toBeTruthy()
  expect(screen.getByTitle('Контекст приложения · shell')).toBeTruthy()
  expect(stored().pendingEdit).toBeUndefined()
  expect(reopened.field.readOnly).toBe(false)
})

it('leaves the message queued when the browser cannot store a recovery copy', () => {
  const fetcher = vi.fn()
  vi.stubGlobal('fetch', fetcher)
  const { edit } = renderQueue()
  const storage = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('quota') })
  try {
    fireEvent.click(edit)
    expect(fetcher).not.toHaveBeenCalled()
    expect(screen.getByText('Сверь @shell')).toBeTruthy()
  } finally { storage.mockRestore() }
})

it('protects the current draft and does not restore an item that already started', async () => {
  const fetcher = vi.fn(async () => Response.json({ error: 'Уже запущено' }, { status: 409 }))
  vi.stubGlobal('fetch', fetcher)
  const { completed, edit, field } = renderQueue()
  fireEvent.change(field, { target: { value: 'Черновик' } })
  fireEvent.click(edit)
  expect(field.value).toBe('Черновик')
  expect(fetcher).not.toHaveBeenCalled()
  fireEvent.change(field, { target: { value: '' } })
  fireEvent.click(edit)
  await waitFor(() => expect(completed).toHaveBeenCalledOnce())
  expect(field.value).toBe('')
  expect(fetcher).toHaveBeenCalledOnce()
  expect(field.readOnly).toBe(false)
  cleanup()
  renderQueue()
  expect(fetcher).toHaveBeenCalledOnce()
})

it('offers immediate text only when the current run accepts it and there is no earlier turn', () => {
  const history: History = {
    chat: { id: 'chat', title: 'chat', status: 'running', updatedAt: '', connectionId: 'target', profileId: null, model: 'one', effort: null },
    messages: [], queue: [],
  }
  const editor = (value: History) => <Composer user="user" history={value} incoming="" completed={vi.fn()} consume={vi.fn()}
    inspect={vi.fn()} openSettings={vi.fn()} refreshCatalog={vi.fn()} catalog={{ profiles: [], connections: [
      { id: 'target', name: 'Test', provider: 'Test', models: [{ id: 'one', name: 'One', efforts: [] }] },
    ] }} />
  const status = () => screen.getByRole('button', { name: 'Отправить' }).title
  const view = render(editor(history))
  expect(status()).toBe('Добавить в очередь')
  view.rerender(editor({ ...history, liveInput: true }))
  expect(status()).toBe('Отправить')
  view.rerender(editor({ ...history, liveInput: true, queue: [{ ...history.chat, id: 'queued', reason: '', text: 'next' }] }))
  expect(status()).toBe('Добавить в очередь')
  view.rerender(editor({ ...history, delivering: 'update' }))
  expect(screen.getByText(/Проверяем доставку/)).toBeTruthy()
  expect(status()).toBe('Добавить в очередь')
})

it('keeps unsent analysis separate from other drafts, restores edits and replaces them on a new analysis', async () => {
  const submit = vi.fn(async (_url: string, _init: RequestInit) => Response.json({ id: 'submitted' }))
  vi.stubGlobal('fetch', submit)
  const profile: Profile = {
    id: 'audit', name: 'Аналитик', connectionId: 'target', model: 'two', effort: null, instructions: '', mcpLaunch: false,
  }
  const props = {
    user: 'user', workspaceId: 'area', incoming: '', completed: vi.fn(),
    consume: vi.fn(), inspect: vi.fn(), openSettings: vi.fn(), refreshCatalog: vi.fn(),
    catalog: { profiles: [profile], connections: [
      { id: 'target', name: 'Test', provider: 'Test', models: ['one', 'two'].map(id => ({ id, name: id, efforts: [] })) },
    ] },
  }
  const field = () => screen.getByRole('textbox', { name: 'Сообщение' }) as HTMLTextAreaElement
  const { rerender } = render(<Composer {...props} />)
  fireEvent.change(field(), { target: { value: 'Существующий черновик' } })
  rerender(<Composer {...props} analysisProfile={profile} incoming="Проверить первый чат" />)
  expect(field().value).toBe('Проверить первый чат')
  fireEvent.change(field(), { target: { value: 'Изменённый анализ' } })
  rerender(<Composer {...props} />)
  expect(field().value).toBe('Существующий черновик')
  rerender(<Composer {...props} analysisProfile={profile} />)
  expect(field().value).toBe('Изменённый анализ')
  rerender(<Composer {...props} />)
  rerender(<Composer {...props} analysisProfile={profile} incoming="Проверить второй чат" />)
  expect(field().value).toBe('Проверить второй чат')
  expect(submit).not.toHaveBeenCalled()
  fireEvent.click(screen.getByRole('button', { name: 'Отправить' }))
  await waitFor(() => expect(props.completed).toHaveBeenCalledWith('submitted'))
  expect(JSON.parse(String(submit.mock.calls[0][1].body))).toMatchObject({
    text: 'Проверить второй чат', profileId: 'audit', model: 'two', workspaceId: 'area',
  })
})
