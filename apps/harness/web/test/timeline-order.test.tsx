// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render } from '@testing-library/react'
import { Timeline } from '../src/Timeline'
import { ToolCalls } from '../src/ToolCalls'
import type { History, Message } from '../src/model'

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

it('refreshes an open live result once when history confirms the same diagnostic', async () => {
  const fetch = vi.fn()
    .mockResolvedValueOnce(Response.json({ output: null }))
    .mockResolvedValueOnce(Response.json({ output: 'Saved output' }))
  vi.stubGlobal('fetch', fetch)
  const item: Message = { id: 'tool', role: 'tool', text: 'Command', diagnosticId: 7, state: 'completed' }
  const calls = (preview?: boolean) => <ToolCalls chat="c" group={[{ ...item, preview }]}
    inspect={() => {}} onResize={() => {}} />
  const { container, rerender, findByText } = render(calls(true))
  fireEvent.click(container.querySelector('summary')!)
  fireEvent.click(container.querySelector('.call-row')!)
  await findByText('Ожидаем сохранения результата…')
  rerender(calls())
  await findByText('Saved output')
  rerender(calls())
  expect(fetch.mock.calls.map(([url]) => url)).toEqual(Array(2).fill('/api/chats/c/diagnostics/7'))
})

it('keeps an inspected call open as the first reply arrives and the live frame is saved', () => {
  const history: History = {
    chat: {
      id: 'c', title: 'Test', status: 'running', updatedAt: '', connectionId: 'conn', profileId: null, model: 'm', effort: null,
    },
    queue: [],
    messages: [
      { id: 'run', role: 'user', text: 'Проверь проект' },
      { id: 'run:tool:1', role: 'tool', text: 'Command', state: 'running', preview: true },
    ],
  }
  const timeline = () => <Timeline history={structuredClone(history)} path="chats/c" catalog={{ profiles: [], connections: [] }}
    select={() => {}} inspect={() => {}} refresh={() => {}} />
  const { container, rerender } = render(timeline())
  fireEvent.click(container.querySelector('summary')!)
  const row = container.querySelector<HTMLButtonElement>('.call-row')!
  row.focus()
  fireEvent.click(row)
  history.messages[1] = { ...history.messages[1], state: 'completed', durationMs: 120, preview: false }
  history.messages.push({ id: 'run:message:a', role: 'assistant', text: 'Проверяю' })
  rerender(timeline())
  expect(container.querySelector('details')?.open).toBe(true)
  expect(container.querySelector('.call-row')?.getAttribute('aria-expanded')).toBe('true')
  expect(document.activeElement).toBe(row)
})

it('keeps two separate tool groups in turn order across a full history refresh', () => {
  const calls = Array.from({ length: 20 }, (_, i): Message => ({
    id: 'run:tool:' + i, role: 'tool', text: 'call_' + i, state: 'completed',
  }))
  const history: History = {
    chat: {
      id: 'c', title: 'Test', status: 'idle', updatedAt: '', connectionId: 'conn', profileId: null, model: 'm', effort: null,
    },
    queue: [],
    messages: [
      { id: 'run', role: 'user', text: 'Проверь проект' },
      { id: 'run:message:a', role: 'assistant', text: 'Просматриваю файлы' },
      ...calls.slice(0, 19),
      { id: 'run:message:b', role: 'assistant', text: 'Проверяю сборку' },
      calls[19],
      { id: 'run:result', role: 'assistant', text: 'Готово' },
    ],
  }
  const timeline = () => <Timeline history={structuredClone(history)} path="chats/c" catalog={{ profiles: [], connections: [] }}
    select={() => {}} inspect={() => {}} refresh={() => {}} />
  const { container, rerender } = render(timeline())
  const groups = () => Array.from(container.querySelectorAll('details'))
  const checkHistory = () => {
    const sequence = container.querySelectorAll('article.user-message, article .prose, details summary')
    expect(Array.from(sequence, node => node.textContent)).toEqual([
      'Проверь проект', 'Просматриваю файлы', 'Вызовы инструментов · 19',
      'Проверяю сборку', 'Вызовы инструментов · 1', 'Готово',
    ])
    const names = groups().map(group => Array.from(group.querySelectorAll('code'), node => node.textContent))
    expect(names).toEqual([calls.slice(0, 19).map(c => c.text), ['call_19']])
  }
  const toggle = (index: number) => fireEvent.click(groups()[index].querySelector('summary')!)
  const open = () => groups().map(group => group.open)

  checkHistory()
  expect(open()).toEqual([false, false])
  toggle(0)
  expect(open()).toEqual([true, false])
  toggle(1)
  expect(open()).toEqual([true, true])
  toggle(0)
  expect(open()).toEqual([false, true])
  rerender(timeline())
  checkHistory()
  expect(open()).toEqual([false, true])
  toggle(1)
  expect(open()).toEqual([false, false])
})
