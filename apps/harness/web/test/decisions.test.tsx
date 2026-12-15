// @vitest-environment jsdom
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

it('does not attempt unsupported next-turn responses', () => {
  render(<Respond decision={{ ...question, delivery: 'next_turn' }} path="chats/c" refresh={() => {}} />)
  expect(screen.getByRole('alert').textContent).toContain('следующем запуске')
  expect(screen.queryByText('Ответить')).toBeNull()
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
  expect(screen.getByRole<HTMLInputElement>('checkbox').checked).toBe(true)
  view.rerender(timeline({ ...question, ...changed }))
  expect(screen.getByRole<HTMLInputElement>('checkbox').checked).toBe(false)
})
