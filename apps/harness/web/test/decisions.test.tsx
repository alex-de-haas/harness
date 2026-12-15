// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { Respond } from '../src/Decisions'
import type { Decision } from '../src/model'

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

const question: Decision = {
  id: 'a', revision: '2', kind: 'question',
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
  expect(JSON.parse(String(fetcher.mock.calls[0][1].body)).response).toEqual({ kind: 'question', answers: { pick: ['x'] } })
})
