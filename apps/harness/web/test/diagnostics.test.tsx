// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { Diagnostics } from '../src/Diagnostics'
import { UsageIndicator } from '../src/Usage'
import { describeTurns, compareRows, excerpt, type RawTurn } from '../src/diagnosticModel'
import { chooseOption } from './controls'

const context = { used: 125, max: 500, estimated: true }
const turn: RawTurn = {
  id: 'one', state: 'succeeded', input: 4, output: 12, context, partial: false,
  calls: [{ id: 41, name: 'read', input: 8, output: 8, state: 'failed', signature: 'same' }],
}
const again: RawTurn = {
  ...turn, id: 'two', inputTokens: 10, outputTokens: 5, partial: true,
  calls: [{ ...turn.calls[0], id: 42, state: 'completed', truncated: true }, { legacy: true, name: 'old', state: 'completed' }],
}
afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

it('counts reported tokens once, distinguishes missing payloads and finds repeated attempts', () => {
  const [a, b] = describeTurns([turn, again])
  expect(a).toMatchObject({ input: 5, output: 3, total: 8, estimated: true })
  expect(b).toMatchObject({ input: 10, output: 5, total: 15, estimated: false })
  expect(b.calls[0]).toMatchObject({ repeat: 1, tokens: 4, estimated: true })
  expect(b.calls[1].repeat).toBeUndefined()
  expect(b.calls[1].tokens).toBeNull()
  for (const dir of [-1,1]) expect(compareRows(b.calls[1], b.calls[0], 'tokens', dir)).toBeGreaterThan(0)
  expect(describeTurns([{ ...turn, inputTokens: 0, outputTokens: 0 }])[0].total).toEqual(0)
})

it('rounds each fallback independently and uses complete tool counts without adding them to a reported turn', () => {
  const raw: RawTurn = { ...turn, input: 1, output: 1, calls: [
    { name: 'read', state: 'completed', input: 1, inputTokens: 7, inputSource: 'reported', inputStored: 1,
      output: 64_000, outputStored: 100, outputTokens: 1000, outputSource: 'tokenizer', outputTruncated: true },
    { name: 'search', state: 'failed', input: 1, output: 5, inputStored: 1, outputStored: 1 },
    { name: 'write', state: 'completed', input: 105, inputTokens: 0, inputSource: 'reported' },
    { name: 'find', state: 'completed', output: 27, outputTokens: 8, outputSource: 'estimated' },
  ] }
  const [a, b] = describeTurns([raw, { ...raw, inputTokens: 6, outputTokens: 2 }])
  expect(a).toMatchObject({ input: 1 + 7 + 1000 + 1 + 2 + 0 + 8, output: 1, estimated: true })
  expect(a.calls[0]).toMatchObject({ tokens: 1007, estimated: false, truncated: true })
  expect(a.calls[1]).toMatchObject({ tokens: 3, estimated: true })
  expect(a.calls[2]).toMatchObject({ tokens: 0, estimated: false })
  expect(a.calls[3]).toMatchObject({ tokens: 8, estimated: true })
  expect(b).toMatchObject({ input: 6, output: 2, total: 8, estimated: false })
})

it('uses a legacy fragment only in the turn estimate, without presenting it as the full size', async () => {
  const raw = { ...turn, calls: [{ id: 4, name: 'read', state: 'completed', output: null, outputStored: 11,
    outputTokens: null, outputTruncated: true, input: 3 }] }
  const [a] = describeTurns([raw])
  expect(a.total).toBe(1 + 3 + 1 + 3)
  expect(a.calls[0].tokens).toBeNull()
  vi.stubGlobal('fetch', async (path: string) => Response.json(path.endsWith('/4')
    ? { output: 'hello world', arguments: '[4]' } : { title: 'Test', turns: [raw] }))
  const view = render(<Diagnostics chatId="chat" />)
  fireEvent.click(await screen.findByRole('button', { name: 'read · вызов №1' }))
  await screen.findByText('hello world')
  expect(screen.getByText('Успешно')).toBeTruthy()
    expect(screen.getByRole('img', { name: 'Усечён результат в диагностике' })).toBeTruthy()
  expect(screen.getByText(/Исходный размер неизвестен/)).toBeTruthy()
  expect(screen.getByText('Фрагмент · 11 Б')).toBeTruthy()
  expect(view.container.querySelector('.dg-row .dg-output')?.textContent).toBe('—')
})

it('distinguishes a command summary from a truncated output', () => {
  const [a] = describeTurns([{ ...turn, calls: Array.from({ length: 60 }, (_, i) => ({
    id: i + 1, name: 'tool' + i, state: 'completed', input: 20, summary: true,
    output: null, outputStored: 17, outputTokens: null, outputTruncated: false,
  })) }])
  expect(a.calls[0]).toMatchObject({ tokens: null, truncated: false })
  expect(a.total).toBe(4 + 60 * (5 + 5))
})

it('passes stable IDs for the selected period, earlier pages and a single turn', async () => {
  const turns = Array.from({ length: 7 }, (_, i) => ({ ...turn, id: 't' + i }))
  vi.stubGlobal('fetch', async (path: string) => Response.json(path.includes('?before=t0')
    ? { title: 'Test', turns: [turn, again], more: false }
    : { title: 'Test', turns, more: true }))
  const open = vi.fn()
  render(<Diagnostics chatId="chat" onAnalyze={open} />)
  const analyze = () => fireEvent.click(screen.getByRole('button', { name: 'Анализ статистики' }))
  await screen.findByRole('button', { name: 'Ранее' })
  analyze()
  expect(open).toHaveBeenLastCalledWith(expect.stringContaining('{"chatId":"chat"}'))
  await chooseOption('Период', 'Последние 3 хода')
  analyze()
  expect(open).toHaveBeenLastCalledWith(expect.stringContaining('{"chatId":"chat","fromTurnId":"t4","toTurnId":"t6"}'))
  fireEvent.click(screen.getByRole('button', { name: /^Ход 6 ·/ }))
  analyze()
  expect(open).toHaveBeenLastCalledWith(expect.stringContaining('{"chatId":"chat","turnId":"t5"}'))
  fireEvent.click(screen.getByRole('button', { name: 'Ранее' }))
  await screen.findByText(/Ходы на странице · 2/)
  analyze()
  expect(open).toHaveBeenLastCalledWith(expect.stringContaining('{"chatId":"chat","fromTurnId":"one","toTurnId":"two"}'))
})

it('splits UTF-8 bytes at code point boundaries and keeps two clipped pieces visibly separate', async () => {
  expect(excerpt('Ω🚀ки', 6)).toEqual(['Ω🚀', 'ки'])
  expect(excerpt('Ω🚀ки', 5)).toBeNull()
  const raw = { ...turn, calls: [{ id: 4, name: 'read', state: 'failed', output: 600, outputStored: 10,
    outputTokens: 151, outputSource: 'tokenizer', outputTruncated: true, input: 300, inputStored: 6,
    inputTruncated: true, inputSource: 'reported', inputTokens: 80 }] }
  vi.stubGlobal('fetch', async (path: string) => Response.json(path.endsWith('/4')
    ? { output: 'Ω🚀ки', outputHeadBytes: 6, arguments: '[1,23]', inputHeadBytes: 3 } : { title: 'Test', turns: [raw] }))
  const view = render(<Diagnostics chatId="chat" />)
  fireEvent.click(await screen.findByRole('button', { name: 'read · вызов №1' }))
  await screen.findByText('Пропущено 590 Б')
  expect(view.container.querySelector('.dg-row .dg-tokens')?.textContent).toBe('231')
  expect(view.container.querySelector('.dg-row .dg-output')?.textContent).toBe('600 Б')
  expect(screen.getByText('Ошибка')).toBeTruthy()
    expect(screen.getByRole('img', { name: 'Усечены аргументы и результат в диагностике' })).toBeTruthy()
  expect([...view.container.querySelectorAll('pre')].map(e => e.textContent))
    .toEqual(['[1,Пропущено 294 Б23]', 'Ω🚀Пропущено 590 Бки'])
})

it('shows a cleared call with the original counters but does not request the deleted payload', async () => {
  const raw = { ...turn, calls: [{ ...turn.calls[0], cleared: true }] }
  const fetch = vi.fn(async () => Response.json({ title: 'Test', turns: [raw] }))
  vi.stubGlobal('fetch', fetch)
  const view = render(<Diagnostics chatId="chat" />)
  fireEvent.click(await screen.findByRole('button', { name: 'read · вызов №1' }))
  expect(screen.getByText(/удалены при очистке/)).toBeTruthy()
  expect(view.container.querySelectorAll('pre')).toHaveLength(0)
  expect(view.container.querySelector('.dg-row .dg-tokens')?.textContent).toBe('≈ 4')
  expect(fetch).toHaveBeenCalledOnce()
})

it('fetches each payload only on demand and keeps it out of the report and chat routes', async () => {
  const requests: string[] = []
  vi.stubGlobal('fetch', async (path: string) => {
    requests.push(path)
    if (path === '/api/chats/chat/diagnostics') return Response.json({ title: 'Test', turns: [turn, again] })
    if (path === '/api/workspaces/area/diagnostics') return Response.json({
      title: 'Workspace', chats: [{ id:'chat', title:'Test', calls:3, turns:2, errors:1, tokens:23, estimated:true }],
    })
    return Response.json({ arguments: '{"key":"abc"}', output: '<script>example()</script>' })
  })
  render(<Diagnostics chatId="chat" workspaceId="area" />)
  fireEvent.click(await screen.findByRole('button',{name:'Повторы 1'}))
  expect(screen.queryByRole('button',{name:'read · вызов №1'})).toBeNull()
  expect(requests).toEqual(['/api/chats/chat/diagnostics'])
  fireEvent.click(screen.getByRole('button',{name:'read · вызов №2'}))
  expect((await screen.findByText('<script>example()</script>')).tagName).toEqual('PRE')
  expect(requests.at(-1)).toEqual('/api/chats/chat/diagnostics/42')
  fireEvent.click(screen.getByText('Сводка по области'))
  await screen.findByText('Workspace')
  expect(requests.at(-1)).toEqual('/api/workspaces/area/diagnostics')
})

it('fetches quota independently of the timeline and preserves zero remaining', async () => {
  const fetch = vi.fn(async () => Response.json({ rows: [{ label:'Daily', unit:'%', remaining:0 }] }))
  vi.stubGlobal('fetch',fetch)
  const { rerender } = render(<UsageIndicator metrics={context} chatId="chat" connectionId="a" />)
  await screen.findByText('Осталось 0%')
  expect(screen.getByText(/Контекст ≈25%/)).toBeTruthy()
  rerender(<UsageIndicator metrics={{ ...context, used: 150 }} chatId="chat" connectionId="a" />)
  expect(fetch).toHaveBeenCalledTimes(1)
  expect(screen.getByText(/Контекст ≈30%/)).toBeTruthy()
  rerender(<UsageIndicator />)
  expect(screen.queryByText('Осталось 0%')).toBeNull()
})
