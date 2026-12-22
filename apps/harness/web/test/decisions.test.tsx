// @vitest-environment jsdom
import './controls'
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { Respond } from '../src/Decisions'
import { Timeline } from '../src/Timeline'
import type { Chat, Decision } from '../src/model'

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

const question: Decision = {
  runId: 'r1', generation: 'g1', id: 'a', revision: '2', kind: 'question',
  questions: [
    { id: 'pick', text: 'Выберите вариант', multiple: true, options: [{ id: 'x', label: 'Вариант' }] },
    { id: 'detail', text: 'Подробности', required: false },
  ],
}

const dismissTitle = 'Закрыть вопрос без ответа'

it('formats question blocks and labels the controls with the visible question', () => {
  const text = 'Выберите **режим**\n\n- [План](https://example.test/plan)\n- `gh`'
  const pick = { ...question.questions![0], multiple: false, text, allowText: true }
  render(<Respond decision={{ ...question, questions: [pick] }} path="chats/c" refresh={() => {}} />)
  expect(screen.getByRole('link', { name: 'План' }).closest('li')).toBeTruthy()
  expect(screen.getByRole('radiogroup', { name: 'Выберите режим План gh' })).toBeTruthy()
  expect(screen.getByRole('textbox', { name: 'Ответ · Выберите режим План gh' })).toBeTruthy()
})

it('does not load remote images or enable raw HTML or scripts in a question', () => {
  const text = '[Ссылка](javascript:alert) ![Фото](https://example.test/image) <button>Нажать</button>'
  const { container } = render(<Respond inbox decision={{ ...question, questions: [{ id: 'q', text }] }}
    path="chats/c" refresh={() => {}} />)
  expect(container.querySelector('img, a[href^="javascript:"]')).toBeNull()
  expect(screen.queryByRole('button', { name: 'Нажать' })).toBeNull()
  expect(screen.getByText('Фото')).toBeTruthy()
})

it.each(['next_turn', 'continue_run'] as const)('dismisses the optional %s question without submitting its draft', async delivery => {
  let release!: (response: Response) => void
  const fetcher = vi.fn<typeof fetch>(() => new Promise<Response>(resolve => { release = resolve }))
  vi.stubGlobal('fetch', fetcher)
  const refresh = vi.fn()
  render(<Respond decision={{ ...question, delivery, isBlocking: false }} path="chats/c" refresh={refresh} />)
  if (delivery === 'continue_run') expect(screen.getByText(/Ответ отправится сразу/)).toBeTruthy()
  fireEvent.change(screen.getByLabelText('Ответ · Подробности'), { target: { value: 'Не отправлять' } })
  const close = screen.getByRole<HTMLButtonElement>('button', { name: dismissTitle })
  expect(close.title).toBe(dismissTitle)
  fireEvent.click(close)
  expect(close.disabled).toBe(true)
  expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Ответить' }).disabled).toBe(true)
  expect(screen.getByRole('textbox').matches(':disabled')).toBe(true)
  expect(fetcher).toHaveBeenCalledOnce()
  const [url, init] = fetcher.mock.calls[0]
  expect(url).toBe('/api/chats/c/dismiss')
  expect(init?.method).toBe('POST')
  expect(JSON.parse(String(init?.body))).toEqual({
    runId: 'r1', generation: 'g1', decisionId: 'a', decisionRevision: '2',
  })
  release(Response.json({ ok: true }))
  await waitFor(() => expect(refresh).toHaveBeenCalledOnce())
  expect(screen.queryByTitle(dismissTitle)).toBeNull()
  expect(screen.queryByText('Ответить')).toBeNull()
})

it('preserves the answer draft and retry key if dismissal is not confirmed', async () => {
  const fetcher = vi.fn<typeof fetch>()
    .mockResolvedValueOnce(Response.json({ state: 'pending' }))
    .mockResolvedValueOnce(Response.json({ ok: false }))
    .mockResolvedValueOnce(Response.json({ state: 'queued' }))
  vi.stubGlobal('fetch', fetcher)
  const refresh = vi.fn()
  render(<Respond inbox decision={{ ...question, delivery: 'next_turn' }} path="chats/c" refresh={refresh} />)
  fireEvent.click(screen.getByText('Вариант'))
  fireEvent.click(screen.getByText('Ответить'))
  await screen.findByText(/пока не подтверждена/)
  fireEvent.click(screen.getByTitle(dismissTitle))
  await waitFor(() => expect(refresh).toHaveBeenCalledTimes(2))
  expect(screen.getByRole('checkbox').getAttribute('aria-checked')).toBe('true')
  fireEvent.click(screen.getByText('Ответить'))
  await screen.findByText(/Ответ принят для следующего хода/)
  expect(fetcher.mock.calls[2][1]?.body).toBe(fetcher.mock.calls[0][1]?.body)
  expect(screen.queryByTitle(dismissTitle)).toBeNull()
})

it('keeps approvals and questions that block the current run actionable', () => {
  const card = (decision: Decision) => <Respond decision={decision} path="chats/c" refresh={() => {}} />
  const view = render(card({ ...question, delivery: 'continue_run' }))
  expect(screen.queryByTitle(dismissTitle)).toBeNull()
  view.rerender(card({ ...question, delivery: 'continue_run', isBlocking: true }))
  expect(screen.queryByTitle(dismissTitle)).toBeNull()
  expect(screen.getByText('Ответить')).toBeTruthy()
  view.rerender(card({ ...question, kind: 'approval', delivery: 'next_turn' }))
  expect(screen.queryByTitle(dismissTitle)).toBeNull()
  expect(screen.getByText('Разрешить')).toBeTruthy()
  expect(screen.getByText('Отклонить')).toBeTruthy()
})

it('answers a next-turn question after the run finished and retries only on request with the same id', async () => {
  const fetcher = vi.fn<typeof fetch>()
    .mockResolvedValueOnce(Response.json({ state: 'pending' }))
    .mockResolvedValueOnce(Response.json({ state: 'queued' }))
  vi.stubGlobal('fetch', fetcher)
  const refresh = vi.fn()
  const chat: Chat = {
    id: 'c', title: 'Chat', status: 'idle', updatedAt: '', connectionId: 'conn', profileId: null, model: 'm', effort: null,
  }
  render(<Timeline path="chats/c" refresh={refresh} select={() => {}} inspect={() => {}}
    history={{ chat, messages: [], queue: [], pending: [{ ...question, delivery: 'next_turn' }] }}
    catalog={{ profiles: [], connections: [] }} />)
  expect(screen.queryByText(/ждёт/)).toBeNull()
  expect(screen.getByText(/может продолжать работу/).textContent).toContain('следующем ходу')
  fireEvent.click(screen.getByText('Ответить'))
  expect(fetcher).not.toHaveBeenCalled()
  fireEvent.click(screen.getByText('Вариант'))
  fireEvent.change(screen.getByLabelText('Ответ · Подробности'), { target: { value: 'С пояснениями' } })
  fireEvent.click(screen.getByText('Ответить'))
  await screen.findByText(/пока не подтверждена/)
  expect(fetcher).toHaveBeenCalledOnce()
  expect(screen.getByRole('checkbox').getAttribute('aria-checked')).toBe('true')
  expect(screen.getByRole<HTMLInputElement>('textbox').value).toBe('С пояснениями')
  const [url, init] = fetcher.mock.calls[0]
  expect(url).toBe('/api/chats/c/respond')
  expect(JSON.parse(String(init?.body))).toEqual({
    runId: 'r1', generation: 'g1', decisionId: 'a', decisionRevision: '2', requestId: expect.any(String),
    response: { kind: 'question', answers: { pick: ['x'], detail: 'С пояснениями' } },
  })
  fireEvent.click(screen.getByText('Ответить'))
  await screen.findByText(/Ответ принят для следующего хода/)
  expect(screen.queryByText('Ответить')).toBeNull()
  expect(fetcher.mock.calls[1][1]?.body).toBe(init?.body)
  expect(refresh).toHaveBeenCalledTimes(2)
})

it('keeps the form after an unexpected receipt and changes the request id when the answer changes', async () => {
  const fetcher = vi.fn<typeof fetch>()
    .mockResolvedValueOnce(Response.json({ state: 'unknown' }))
    .mockResolvedValueOnce(Response.json({ state: 'applied' }))
  vi.stubGlobal('fetch', fetcher)
  const refresh = vi.fn()
  render(<Respond decision={{ ...question, delivery: 'next_turn' }} path="chats/c" refresh={refresh} />)
  fireEvent.click(screen.getByText('Вариант'))
  fireEvent.click(screen.getByText('Ответить'))
  await waitFor(() => expect(refresh).toHaveBeenCalledOnce())
  expect(screen.getByRole('checkbox').getAttribute('aria-checked')).toBe('true')
  fireEvent.change(screen.getByLabelText('Ответ · Подробности'), { target: { value: 'Другой ответ' } })
  fireEvent.click(screen.getByText('Ответить'))
  await screen.findByText(/Ответ принят для следующего хода/)
  const [original, edited] = fetcher.mock.calls.map(([, init]) => JSON.parse(String(init?.body)))
  expect(edited.requestId).not.toBe(original.requestId)
})

it('preserves array answers for multiple-choice questions and omits optional empty answers', async () => {
  const fetcher = vi.fn(async (_url: string, _init: RequestInit) => Response.json({ ok: true }))
  vi.stubGlobal('fetch', fetcher)
  const refresh = vi.fn()
  render(<Respond decision={question} path="chats/c" refresh={refresh} />)
  fireEvent.click(screen.getByText('Вариант'))
  fireEvent.click(screen.getByText('Ответить'))
  await waitFor(() => expect(refresh).toHaveBeenCalledOnce())
  expect(JSON.parse(String(fetcher.mock.calls[0][1].body))).toMatchObject({
    runId: 'r1', generation: 'g1', decisionId: 'a', decisionRevision: '2', response: { kind: 'question', answers: { pick: ['x'] } },
  })
})

it('does not offer a reply without a run reference', () => {
  render(<Respond decision={{ ...question, runId: '' }} path="chats/c" refresh={() => {}} />)
  expect(screen.getByRole('alert').textContent).toContain('запуск')
  expect(screen.queryByText('Ответить')).toBeNull()
})

it.each([{ runId: 'r2' }, { generation: 'g2' }])('discards stale form state when the run identity changes: %j', changed => {
  const chat: Chat = {
    id: 'c', title: 'Chat', status: 'running', updatedAt: '', connectionId: 'conn', profileId: null, model: 'm', effort: null,
  }
  const timeline = (item: Decision) => <Timeline path="chats/c" refresh={() => {}} select={() => {}} inspect={() => {}}
    history={{ chat, messages: [], queue: [], pending: [item] }} catalog={{ profiles: [], connections: [] }} />
  const view = render(timeline(question))
  fireEvent.click(screen.getByText('Вариант'))
  expect(screen.getByRole('checkbox').getAttribute('aria-checked')).toBe('true')
  view.rerender(timeline({ ...question, ...changed }))
  expect(screen.getByRole('checkbox').getAttribute('aria-checked')).toBe('false')
})
