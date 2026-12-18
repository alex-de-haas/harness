// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { Timeline } from '../src/Timeline'
import type { History, Message } from '../src/model'

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

const failed: Message = {
  id: 'job', role: 'user', text: 'Проверь проект', failed: true,
  failureReason: 'Не удалось подготовить рабочую область.', retryable: true,
}
const history: History = {
  chat: { id: 'c', title: 'Test', status: 'error', paused: true, updatedAt: '', connectionId: 'target', profileId: null, model: 'one', effort: null },
  messages: [failed], queue: [],
}
const timeline = (value: History, refresh = vi.fn()) => <Timeline history={value} path="chats/c" refresh={refresh}
  catalog={{ connections: [], profiles: [] }} select={() => {}} inspect={() => {}} />

it('locks retry during submission and reuses the same request ID after a lost response and history refresh', async () => {
  let reject!: () => void
  const send = vi.fn<typeof fetch>()
    .mockImplementationOnce(() => new Promise((_resolve, fail) => { reject = fail }))
    .mockResolvedValueOnce(Response.json({ ok: true, id: 'c' }))
  vi.stubGlobal('fetch', send)
  const refresh = vi.fn()
  const view = render(timeline(history, refresh))
  const button = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Отправить повторно' })
  fireEvent.click(button())
  expect(button().disabled).toBe(true)
  fireEvent.click(button())
  expect(send).toHaveBeenCalledOnce()
  reject()
  await waitFor(() => expect(button().disabled).toBe(false))
  view.rerender(timeline(structuredClone(history), refresh))
  fireEvent.click(button())
  await screen.findByText('Сообщение добавлено в очередь.')
  expect(screen.queryByText('Отправить повторно')).toBeNull()
  expect(refresh).toHaveBeenCalledTimes(2)
  const [url, options] = send.mock.calls[0]
  expect(url).toBe('/api/chats/c/messages/job/retry')
  expect(options?.method).toBe('POST')
  expect(JSON.parse(String(options?.body))).toEqual({ requestId: expect.stringMatching(/^[0-9a-f-]{36}$/) })
  expect(send.mock.calls[1][1]?.body).toBe(options?.body)
})

it('only offers retry with explicit permission for a confirmed unsent prompt', () => {
  const view = render(timeline({ ...history, messages: [{ ...failed, deliveryUnknown: true }] }))
  expect(screen.getByText(/не подтвердил доставку/)).toBeTruthy()
  expect(screen.queryByText('Сообщение не отправлено.')).toBeNull()
  expect(screen.queryByText('Отправить повторно')).toBeNull()
  view.rerender(timeline({ ...history, messages: [{ ...failed, retryable: false }] }))
  expect(screen.getByText('Сообщение не отправлено.')).toBeTruthy()
  expect(screen.queryByText('Отправить повторно')).toBeNull()
  view.rerender(timeline({ ...history, recovery: { job: 'job', interrupted: true, stopping: false } }))
  expect(screen.getByText('Проверить состояние')).toBeTruthy()
  expect(screen.queryByText('Отправить повторно')).toBeNull()
})
