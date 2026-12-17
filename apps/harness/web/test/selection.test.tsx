// @vitest-environment jsdom
import { useState } from 'react'
import { afterEach, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { chooseOption } from './controls'
import { TargetFields } from '../src/Selection'
import { manual, type Connection } from '../src/model'

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

const original: Connection = {
  id: 'legacy', appId: 'hosty.codex-provider', provider: 'Codex Provider', name: 'Основной',
  models: [{ id: 'old', name: 'Old', efforts: [] }],
}
const current: Connection = {
  ...original, id: 'rust', appId: 'haas.codex-provider',
  models: [{ id: 'new', name: 'New', efforts: [] }],
}

function Fields({ connections }: { connections: Connection[] }) {
  const [value, change] = useState(manual(connections[0]))
  return <TargetFields catalog={{ connections, profiles: [] }} value={value} change={change} />
}

it('keeps identically named Codex installations and their connections separate', async () => {
  render(<Fields connections={[
    original, { ...original, id: 'second', name: 'Запасной' }, current,
  ]} />)
  const field = (name: string) => screen.getByRole('combobox', { name })
  expect(field('Провайдер').textContent).toBe('Codex Provider · hosty.codex-provider')
  await chooseOption('Провайдер', 'Codex Provider · haas.codex-provider')
  expect(field('Модель').textContent).toBe('New')
  fireEvent.keyDown(field('Подключение'), { key: 'Enter' })
  const options = await screen.findAllByRole('option')
  expect(options.map(o => o.textContent)).toEqual(['Основной'])
  fireEvent.click(options[0])
  await chooseOption('Провайдер', 'Codex Provider · hosty.codex-provider')
  await chooseOption('Подключение', 'Запасной')
  expect(field('Модель').textContent).toBe('Old')
})

it('omits the app ID for a single provider, even with multiple connections', () => {
  render(<Fields connections={[current, { ...current, id: 'other', name: 'Другой' }]} />)
  expect(screen.getByRole('combobox', { name: 'Провайдер' }).textContent).toBe('Codex Provider')
})
