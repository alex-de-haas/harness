import { expect, test } from '@playwright/test'

const button = (page, name) => page.getByRole('button', { name, exact: true })
const editor = page => page.getByRole('textbox', { name: 'Сообщение', exact: true })

async function fixture(page) {
  const calls = []
  const target = { model: 'one', effort: null, connectionId: 'conn', profileId: null }
  const workspace = { id: 'area', title: 'Релиз' }
  const main = { ...target, id: 'm', workspaceId: workspace.id, title: 'План', status: 'idle' }
  const child = { ...main, id: 'c', title: 'Ревью', profileId: 'review', parentId: 'm', linkKind: 'consult' }
  const answer = { id: 'j:message:"original"', role: 'assistant', text: 'Решение принято. Следующий шаг.' }
  const state = {
    'auth/me': { active: true, userId: 'u1', appId: 'haas.harness', hostRole: 'host.admin' },
    chats: { chats: [main], workspaces: [workspace] },
    'workspaces/area': { workspace },
    'chats/m': { chat: main, links: [], queue: [], messages: [{ id: 'j', role: 'user', text: 'Первый вопрос' }, answer] },
    'chats/c': { chat: child, links: [{ id: 'm', title: 'План', parent: true, kind: 'consult' }], queue: [],
      messages: [{ id: 'reply', role: 'assistant', text: 'Добавить тесты.' }] },
    connections: { connections: [{ id: 'conn', provider: 'Test', name: 'Личное', ready: true, models: [
      { id: 'one', name: 'One', efforts: [] }, { id: 'two', name: 'Two', efforts: ['high'] },
    ] }] },
    profiles: { profiles: [{ ...target, id: 'review', mcpLaunch: false, name: 'Ревьюер' }] },
  }
  await page.route('**/api/**', route => {
    const req = route.request()
    const path = new URL(req.url()).pathname.slice(5)
    if (req.method() === 'GET') return route.fulfill({ json: state[path] ?? {} })
    const body = req.postDataJSON()
    calls.push({ path, body })
    if (path === 'chats/m/pin') answer.pinned = body.pinned
    if (path === 'chats/m/consult') {
      state.chats.chats.push(child)
      state['chats/m'].links.push({ id: 'c', title: 'Ревью', parent: false, kind: 'consult' })
      return route.fulfill({ json: { id: 'c', ok: true } })
    }
    return route.fulfill({ json: { ok: true } })
  })
  await page.goto('/?chat=m')
  await expect(editor(page)).toBeVisible()
  return calls
}

test('consult with a manual-only profile and return a reviewed excerpt into the existing draft', async ({ page }) => {
  const calls = await fixture(page)
  await editor(page).fill('Мой черновик')
  await button(page, 'Консультация').click()
  const modal = page.getByRole('dialog')
  await expect(modal.getByText(/общую рабочую область/)).toBeVisible()
  await modal.getByLabel('Модель').click()
  await page.getByRole('option', { name: 'Two', exact: true }).click()
  await expect(modal.getByLabel('Уровень рассуждения')).toHaveText('Высокое')
  await modal.getByLabel('Профиль').click()
  await page.getByRole('option', { name: 'Ревьюер', exact: true }).click()
  await expect(modal.getByRole('combobox', { name: 'Модель' })).toHaveCount(0)
  await modal.getByLabel('Профиль').click()
  await page.getByRole('option', { name: 'Без профиля', exact: true }).click()
  await expect(modal.getByRole('combobox', { name: 'Модель' })).toHaveText('One')
  await modal.getByLabel('Профиль').click()
  await page.getByRole('option', { name: 'Ревьюер', exact: true }).click()
  await modal.getByLabel('Ваш вопрос').fill('Оцени решение')
  const excerpt = modal.getByLabel('Сообщение или фрагмент')
  await excerpt.fill('Неверная цитата')
  await expect(button(modal, 'Спросить в новом чате')).toBeDisabled()
  await excerpt.fill('Решение принято.')
  await button(modal, 'Спросить в новом чате').click()
  await expect(button(page, 'Консультация · План')).toBeVisible()
  expect(calls).toEqual([{ path: 'chats/m/consult', body: { messageId: 'j:message:"original"', quote: 'Решение принято.',
    prompt: 'Оцени решение', requestId: expect.any(String), profileId: 'review', model: 'one', effort: null,
    connectionId: 'conn', workspaceId: 'area' } }])
  await button(page, 'Вернуть в черновик').click()
  await modal.getByLabel('Ваш комментарий').fill('Согласен')
  await button(modal, 'В черновик').click()
  await expect(editor(page)).toHaveValue('Мой черновик\n\nДобавить тесты.\n\nСогласен')
  await button(page, 'Консультация · Ревью').click()
  await button(page, 'Консультация · План').click()
  await expect(editor(page)).toHaveValue('Мой черновик\n\nДобавить тесты.\n\nСогласен')
  expect(calls).toHaveLength(1)
})

test('pins use stable message ids and support navigation and removal in a narrow chat', async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 740 })
  const calls = await fixture(page)
  await button(page, 'Закрепить ответ').click()
  await button(page, 'Закреплённые сообщения · 1').click()
  const panel = page.getByRole('dialog')
  await panel.getByTitle('Перейти к сообщению').click()
  await expect(panel).toHaveCount(0)
  await button(page, 'Закреплённые сообщения · 1').click()
  await button(panel, 'Открепить ответ').click()
  await expect(panel.getByText(/значком булавки/)).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(button(page, 'Закрепить ответ')).toBeVisible()
  expect(calls.map(c => c.body)).toEqual([true, false].map(pinned => ({ messageId: 'j:message:"original"', pinned })))
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(360)
})
