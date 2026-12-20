// @vitest-environment jsdom
import { act, cleanup, fireEvent, render } from '@testing-library/react'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { AssistantText } from '../src/AssistantText'
import { Timeline } from '../src/Timeline'
import type { History } from '../src/model'

const motion = Object.assign(new EventTarget(), { matches: false })
beforeEach(() => {
  vi.useFakeTimers()
  motion.matches = false
  vi.stubGlobal('matchMedia', () => motion)
})
afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
  vi.useRealTimers()
})

const tick = (ms: number) => act(() => vi.advanceTimersByTime(ms))
const live = (text: string) => <AssistantText text={text} streaming />

it('keeps streaming Mermaid as code until the message is final', () => {
  const view = render(live('```mermaid\nflowchart LR\nA -->'))
  expect(view.container.querySelector('code.language-mermaid')?.textContent).toContain('A -->')
  expect(view.container.querySelector('figure')).toBeNull()
  const light = { theme: 'light' }
  vi.stubGlobal('harnessTheme', { getSnapshot: () => light, subscribe: () => () => {} })
  view.rerender(<AssistantText streaming={false} text={'```mermaid\nflowchart LR\nA --> B\n```'} />)
  expect(view.container.querySelector('figure code')?.textContent).toContain('A --> B')
})

it('terminates a stalled Mermaid worker and still renders the next diagram', async () => {
  const light = { theme: 'light' }
  vi.stubGlobal('harnessTheme', { getSnapshot: () => light, subscribe: () => () => {} })
  const terminate = vi.fn()
  vi.stubGlobal('Worker', class {
    terminate = terminate
    onmessage?: (event: MessageEvent) => void
    postMessage({ source }: { source: string }) {
      if (source.includes('second')) {
        this.onmessage?.(new MessageEvent('message', { data: { src: 'data:image/svg+xml,test', width: 200, height: 100 } }))
      }
    }
  })
  const text = ['first', 'second'].map(id => '```mermaid\ngraph TD\n' + id + '\n```').join('\n\n')
  const view = render(<AssistantText streaming={false} text={text} />)
  await act(async () => { await vi.runAllTimersAsync() })
  expect(terminate).toHaveBeenCalledTimes(2)
  expect(view.container.querySelector('figure code')?.textContent).toContain('first')
  expect(view.container.querySelector('figure img')?.getAttribute('src')).toBe('data:image/svg+xml,test')
})

it('reveals words, never replays the mounted snapshot and catches up while chunks keep arriving', () => {
  const view = render(live('В начале'))
  expect(view.container.textContent).toBe('В начале')
  let text = 'В начале один два три четыре'
  view.rerender(live(text))
  tick(32)
  expect(view.container.textContent?.trim()).toBe('В начале один')
  for (const word of ['пять', 'шесть', 'семь']) {
    text += ' ' + word
    view.rerender(live(text))
    tick(32)
  }
  expect(view.container.textContent).toBe('В начале один два три четыре пять шесть семь')
})

it('flushes immediately on corrections and final messages, with no pending tick to overwrite them', () => {
  const view = render(live('начало'))
  view.rerender(live('начало один два три четыре'))
  tick(32)
  view.rerender(live('замена'))
  expect(view.container.textContent).toBe('замена')
  view.rerender(live('замена ещё несколько слов'))
  view.rerender(<AssistantText streaming={false} text="Готово **полностью**" />)
  expect(view.container.querySelector('strong')?.textContent).toBe('полностью')
  tick(1000)
  expect(view.container.textContent).toBe('Готово полностью')
})

it('shows intact markdown and unicode without processing a large code block for each incoming word', () => {
  const start = '```ts\n' + '  const a = 1;\n'.repeat(650)
  const view = render(live(start))
  expect(view.container.querySelector('code')?.textContent).toContain('  const a = 1;')
  const delta = '  // 🙂 новый комментарий'
  for (const part of [delta.slice(0, 7), delta]) {
    view.rerender(live(start + part))
    tick(40)
    expect(view.container.textContent).not.toContain('🙂')
  }
  tick(20)
  expect(view.container.querySelector('code')?.textContent).toContain(delta)
})

it('bypasses motion when the tab is hidden or the OS requests reduced motion, including mid-batch', () => {
  const tab = vi.spyOn(document, 'hidden', 'get').mockReturnValue(false)
  const view = render(live('А'))
  view.rerender(live('А Б В Г'))
  tab.mockReturnValue(true)
  act(() => document.dispatchEvent(new Event('visibilitychange')))
  expect(view.container.textContent).toBe('А Б В Г')
  view.rerender(live('А Б В Г Д'))
  expect(view.container.textContent).toBe('А Б В Г Д')
  tab.mockReturnValue(false)
  view.rerender(live('А Б В Г Д Е Ж'))
  motion.matches = true
  act(() => motion.dispatchEvent(new Event('change')))
  expect(view.container.textContent).toBe('А Б В Г Д Е Ж')
  view.rerender(live('А Б В Г Д Е Ж З'))
  expect(view.container.textContent).toBe('А Б В Г Д Е Ж З')
})

function timeline(text: string, job = 'current', status: History['chat']['status'] = 'running') {
  const history: History = {
    chat: { id: 'chat', title: 'Test', status, updatedAt: '', connectionId: 'conn', profileId: null, model: 'm', effort: null },
    live: { job, sequence: '1' }, queue: [],
    messages: [{ role: 'assistant', id: 'current:message:a', text, streaming: true }],
  }
  return <Timeline history={history} path="chats/chat" refresh={() => {}} select={() => {}}
    inspect={() => {}} catalog={{ profiles: [], connections: [] }} />
}

it('only animates the active job and respects scrolling back while new lines arrive', () => {
  let resize = () => {}
  vi.stubGlobal('ResizeObserver', class {
    constructor(callback: () => void) { resize = callback }
    observe() {}
    disconnect() {}
  })
  const view = render(timeline('Один'))
  const viewport = view.container.firstElementChild as HTMLDivElement
  Object.defineProperties(viewport, { clientHeight: { value: 500 }, scrollHeight: { value: 1000 } })
  viewport.scrollTop = 470
  fireEvent.scroll(viewport)
  view.rerender(timeline('Один два три четыре пять'))
  tick(32)
  expect(view.container.querySelector('.prose')?.textContent?.trim()).toBe('Один два')
  resize()
  expect(viewport.scrollTop).toBe(470)
  viewport.scrollTop = 500
  fireEvent.scroll(viewport)
  resize()
  expect(viewport.scrollTop).toBe(1000)
  view.rerender(timeline('Один два три четыре пять шесть', 'next'))
  expect(view.container.querySelector('.prose')?.textContent).toBe('Один два три четыре пять шесть')
  view.rerender(timeline('Один два три четыре пять шесть семь', 'current', 'idle'))
  expect(view.container.querySelector('.prose')?.textContent).toBe('Один два три четыре пять шесть семь')
})
