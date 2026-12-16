// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { Composer } from '../src/Composer'
import type { Profile } from '../src/model'

afterEach(() => {
  cleanup()
  sessionStorage.clear()
  vi.unstubAllGlobals()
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
