// @vitest-environment jsdom
import { chooseOption } from './controls'
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { Preferences } from '../src/Settings'
import { Diagnostics } from '../src/Diagnostics'

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

const catalog = {
  profiles: [{ id: 'p', name: 'Проверка', connectionId: 'c', model: 'm', effort: null, instructions: '', mcpLaunch: false }],
  connections: [{ id: 'c', provider: 'Test', name: 'Local', models: [{ id: 'm', name: 'Test', efforts: [] }] }],
}

it('keeps unsaved instructions separate from the run limit and preserves the saved limit', async () => {
  const bodies: unknown[] = []
  vi.stubGlobal('fetch', async (_url: string, init: RequestInit) => {
    if (init.method === 'PUT') bodies.push(JSON.parse(String(init.body)))
    return Response.json({ maxRuns: 3, instructions: 'Исходный текст' })
  })
  render(<Preferences catalog={catalog} refresh={() => {}} close={() => {}} section="instructions" running={2} />)
  fireEvent.change(await screen.findByLabelText('Общие инструкции для агентов'), { target: { value: 'Новый текст' } })
  fireEvent.click(screen.getByText('Запуски'))
  fireEvent.change(screen.getByLabelText('Одновременные запуски'), { target: { value: '4' } })
  fireEvent.click(screen.getByText('Сохранить'))
  await screen.findByText('Сейчас работают 2 из 4')
  fireEvent.click(screen.getByRole('button', { name: 'Общие инструкции' }))
  fireEvent.click(screen.getByText('Сохранить'))
  await waitFor(() => expect(bodies).toEqual([
    { maxRuns: 4, instructions: 'Исходный текст' },
    { maxRuns: 4, instructions: 'Новый текст' },
  ]))
})

it('lets the user clear the default workspace instructions without restoring them on save', async () => {
  const instructions = 'Перед изменением кода создайте рабочую область для текущего чата.'
  const bodies: unknown[] = []
  vi.stubGlobal('fetch', async (_url: string, init: RequestInit) => {
    if (init.method === 'PUT') bodies.push(JSON.parse(String(init.body)))
    return Response.json({ maxRuns: 4, instructions })
  })
  render(<Preferences catalog={catalog} refresh={() => {}} close={() => {}} section="instructions" />)
  const field = await screen.findByLabelText<HTMLTextAreaElement>('Общие инструкции для агентов')
  expect(field.value).toBe(instructions)
  fireEvent.change(field, { target: { value: '' } })
  fireEvent.click(screen.getByText('Сохранить'))
  await waitFor(() => expect(bodies).toEqual([{ maxRuns: 4, instructions: '' }]))
  expect(field.value).toBe('')
})

it('offers a manual profile for analysis and only drafts aggregate diagnostics, without payload lookups', async () => {
  const request = vi.fn(async () => Response.json({
    title: 'Проверка памяти',
    turns: [{ id: 'turn', input: 20, output: 100, calls: [
      { id: 11, name: 'read_file', signature: 'same', output: 20, state: 'failed' },
      { id: 12, name: 'read_file', signature: 'same', output: 40, state: 'completed', truncated: true },
    ] }],
  }))
  vi.stubGlobal('fetch', request)
  const open = vi.fn()
  render(<Diagnostics catalog={catalog} onAnalyze={open} chatId="chat" />)
  fireEvent.click(await screen.findByRole('button', { name: 'Анализ профилем' }))
  await chooseOption('Профиль', 'Проверка')
  fireEvent.change(screen.getByLabelText('Задание'), { target: { value: 'Проверь расход' } })
  expect(open).not.toHaveBeenCalled()
  fireEvent.click(screen.getByRole('button', { name: 'Открыть черновик' }))
  expect(open).toHaveBeenCalledWith('p', expect.stringContaining('Проверь расход'))
  expect(open.mock.calls[0][1]).toContain('"read_file" — 2 / 1 / 1 / 1')
  expect(request).toHaveBeenCalledTimes(1)
})
