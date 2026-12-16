import { expect, test } from '@playwright/test'

const button = (parent, name) => parent.getByRole('button', { name, exact: true })
async function fixture(page) {
  const calls = []
  const chat = { id: 'm', status: 'running', title: 'Восстановление сессии', pendingCount: 1,
    connectionId: 'other', model: 'one', effort: null, profileId: null }
  const decision = { id: 'd', runId: 'j15', generation: '7', revision: '9007199254740993',
    kind: 'question', title: 'Проверяем оба варианта?', delivery: 'continue_run',
    questions: [{ id: 'q', text: 'Режим', options: [{ id: 'plan', label: 'Только план' }], allowText: true }] }
  const history = { chat, queue: [], pending: [decision], authors: {}, messages: [] }
  for (let turn = 1; turn <= 15; turn++) {
    const job = 'j' + turn
    history.authors[job] = { appId: turn === 1 ? 'a' : 'b', connectionId: turn === 1 ? 'first' : 'other',
      firstObservedAt: '2026-03-20T09:00:00Z' }
    history.messages.push({ id: job, role: 'user', text: 'Задача ' + turn })
    history.messages.push({ id: job + ':tool:1', role: 'tool', text: 'read_file' })
    history.messages.push({ id: job + ':msg:1', role: 'assistant', text: 'Ответ ' + turn, pinned: turn === 1 })
  }
  const inbox = { items: [{ chatId: chat.id, decision }] }
  const data = {
    'auth/me': { active: true, userId: 'u1', appId: 'haas.harness', hostRole: 'host.admin' },
    chats: { chats: [chat] }, 'chats/m': history, attention: inbox, profiles: { profiles: [] },
    connections: { connections: ['first', 'other'].map((id, i) => ({ id, appId: i ? 'b' : 'a',
      provider: i ? 'Second' : 'First', name: 'Основной', models: [{ id: 'one', name: 'One', efforts: [] }] })) },
    appearance: { origin: 'https://core.test', apps: { a: { icon: '/api/apps/a/assets/test.svg' },
      b: { icon: 'https://untrusted.invalid/example.svg' } } },
  }
  await page.route('https://untrusted.invalid/**', route => { calls.push('unexpected icon'); return route.abort() })
  await page.route('**/api/**', route => {
    const req = route.request()
    const path = new URL(req.url()).pathname.slice(5)
    if (path === 'apps/a/assets/test.svg') return route.fulfill({ contentType: 'image/svg+xml',
      body: '<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12"><circle r="8"/></svg>' })
    if (path === 'chats/m/respond') {
      calls.push(req.postDataJSON())
      inbox.items = []
      history.pending = []
      chat.pendingCount = 0
      return route.fulfill({ json: { state: 'accepted' } })
    }
    return route.fulfill({ json: data[path] ?? {} })
  })
  return calls
}

test('the inbox shares an unsent answer with the conversation, including after a refresh of its data', async ({ page }) => {
  const calls = await fixture(page)
  await page.goto('/?screen=attention')
  await page.getByLabel('Ответ · Режим').fill('Свой вариант')
  await button(page.getByRole('main'), 'Восстановление сессии').click()
  await expect(page.getByLabel('Ответ · Режим')).toHaveValue('Свой вариант')
  await page.getByLabel('Только план').check()
  await page.getByRole('navigation').getByText('Требует внимания').click()
  await expect(page.getByLabel('Только план')).toBeChecked()
  await expect(page.getByLabel('Ответ · Режим')).toHaveValue('')
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect(page.getByLabel('Только план')).toBeChecked()
  await button(page, 'Ответить').click()
  await expect(page.getByText('Все запросы обработаны')).toBeVisible()
  expect(calls).toEqual([expect.objectContaining({ runId: 'j15', decisionId: 'd',
    decisionRevision: '9007199254740993', response: { kind: 'question', answers: { q: 'plan' } } })])
})

test('old pins reveal earlier turns with the original provider and keep the desktop panel docked', async ({ page }) => {
  const calls = await fixture(page)
  await page.setViewportSize({ width: 1550, height: 900 })
  await page.goto('/?chat=m')
  await expect(page.getByText('Предыдущие сообщения')).toHaveCount(1)
  await button(page, 'Закреплённые сообщения · 1').click()
  await page.getByTitle('Перейти к сообщению').click()
  const message = page.locator('article').filter({ hasText: 'Ответ 1' }).first()
  await expect(message).toBeInViewport()
  await expect(message.getByText('First')).toBeVisible()
  await expect(message.locator('time')).toHaveAttribute('datetime', '2026-03-20T09:00:00.000Z')
  await expect(message.locator('img')).toHaveAttribute('src', 'https://core.test/api/apps/a/assets/test.svg')
  await expect(message.locator('details')).toHaveCount(1)
  await expect(page.getByTitle('Перейти к сообщению')).toBeVisible()
  await expect(page.getByText('Предыдущие сообщения')).toHaveCount(0)
  expect(calls).toEqual([])
})
