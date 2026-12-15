// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { MessageActions } from '../src/Links'
import type { Chat } from '../src/model'

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

it('preserves the reviewed source, manual target and request id when a consultation response is lost', async () => {
  const calls: unknown[] = []
  vi.stubGlobal('fetch', async (_: string, init: RequestInit) => {
    calls.push(JSON.parse(String(init.body)))
    if (calls.length === 1) throw new Error('offline')
    return Response.json({ id: 'consultation' })
  })
  const select = vi.fn()
  const chat: Chat = {
    id: 'main', title: 'План', updatedAt: '', status: 'running',
    connectionId: 'original', model: 'one', effort: null, profileId: 'profile',
  }
  const props = {
    catalog: { profiles: [], connections: [
      { id: 'original', name: 'Основной', provider: 'Test', models: [{ id: 'one', name: 'One', efforts: [] }] },
      { id: 'other', name: 'Второй', provider: 'Other', models: [{ id: 'two', name: 'Two', efforts: ['medium'] }] },
    ] },
    message: { id: 'msg', role: 'assistant' as const, text: 'План' }, select, refresh: vi.fn(),
  }
  const { rerender } = render(<MessageActions {...props} chat={chat} />)
  fireEvent.click(screen.getByTitle('Консультация'))
  fireEvent.change(screen.getByLabelText('Провайдер'), { target: { value: 'Other' } })
  fireEvent.change(screen.getByLabelText('Ваш вопрос'), { target: { value: 'Риски?' } })
  const submit = screen.getByRole('button', { name: 'Спросить в новом чате' }) as HTMLButtonElement
  fireEvent.click(submit)
  await waitFor(() => expect(submit.disabled).toBe(false))
  expect(select).not.toHaveBeenCalled()
  // Polling must not silently expand the excerpt or share a newly attached workspace.
  rerender(<MessageActions {...props} chat={{ ...chat, workspaceId: 'added' }} message={{ ...props.message, text: 'План обновлён' }} />)
  fireEvent.click(submit)
  await waitFor(() => expect(select).toHaveBeenCalledWith('consultation'))
  expect(calls[0]).toEqual({
    requestId: expect.any(String), messageId: 'msg', quote: 'План', prompt: 'Риски?', workspaceId: null,
    connectionId: 'other', model: 'two', effort: 'medium', profileId: null,
  })
  expect(calls).toEqual([calls[0], calls[0]])
})
