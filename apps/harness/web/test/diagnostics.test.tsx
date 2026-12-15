// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { Diagnostics } from '../src/Diagnostics'
import { UsageIndicator } from '../src/Usage'
import { describeTurns, compareRows, type RawTurn } from '../src/diagnosticModel'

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
  expect(b.calls[0]).toMatchObject({ repeat: 1, tokens: 2 })
  expect(b.calls[1].repeat).toBeUndefined()
  expect(b.calls[1].tokens).toBeNull()
  for (const dir of [-1,1]) expect(compareRows(b.calls[1], b.calls[0], 'tokens', dir)).toBeGreaterThan(0)
  expect(describeTurns([{ ...turn, inputTokens: 0, outputTokens: 0 }])[0].total).toEqual(0)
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
