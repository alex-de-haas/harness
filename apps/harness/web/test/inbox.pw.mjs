import { expect, test } from '@playwright/test'

const button = (parent, name) => parent.getByRole('button', { name, exact: true })
const modeAnswer = page => page.getByRole('textbox', { name: 'Ответ · Режим', exact: true })
async function fixture(page, nextTurn = false, questionText = 'Режим') {
  const calls = []
  const chat = { id: 'm', status: 'running', title: 'Восстановление сессии', pendingCount: 1,
    connectionId: 'other', model: 'one', effort: null, profileId: null }
  const decision = { id: 'd', runId: 'j15', generation: '7', revision: '9007199254740993',
    kind: 'question', title: 'Проверяем оба варианта?', delivery: 'continue_run',
    questions: [{ id: 'q', text: questionText, options: [{ id: 'plan', label: 'Только план' }], allowText: true }] }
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
  if (nextTurn) {
    // An older run's question is still open while a newer run is active.
    decision.runId = 'j2'
    decision.delivery = 'next_turn'
    const approval = { id: 'd', runId: 'j15', generation: '7', revision: decision.revision,
      kind: 'approval', title: 'Проверить сборку?', delivery: 'continue_run' }
    chat.pendingCount = 2
    history.pending.push(approval)
    inbox.items.push({ chatId: chat.id, decision: approval })
  }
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
    if (path === 'chats/m/queue/answer' && req.method() === 'DELETE') {
      history.queue = []
      history.pending.unshift(decision)
      inbox.items.unshift({ chatId: chat.id, decision })
      chat.pendingCount = 2
      return route.fulfill({ json: { ok: true } })
    }
    if (path === 'chats/m/dismiss' && req.method() === 'POST') {
      calls.push({ path, body: req.postDataJSON() })
      history.pending = history.pending.filter(item => item !== decision)
      inbox.items = inbox.items.filter(item => item.decision !== decision)
      chat.pendingCount = history.pending.length
      return route.fulfill({ json: { ok: true } })
    }
    if (path === 'chats/m/respond') {
      calls.push(req.postDataJSON())
      if (nextTurn) {
        chat.pendingCount = 1
        history.pending = history.pending.slice(1)
        inbox.items = inbox.items.slice(1)
        history.queue.push({ ...chat, id: 'answer', text: 'Текст ответа', reason: 'Ответ на вопрос агента' })
        return route.fulfill({ json: { state: 'queued' } })
      }
      inbox.items = []
      history.pending = []
      chat.pendingCount = 0
      return route.fulfill({ json: { state: 'accepted' } })
    }
    return route.fulfill({ json: data[path] ?? {} })
  })
  return calls
}

test('question links and formatting work in the inbox and chat without disturbing the answer', async ({ page, context }) => {
  const url = 'https://example.test/actions/runs/56'
  const calls = await fixture(page, true, 'В [GitHub Actions](' + url + ') **ошибка**. Проверить `gh`?')
  await context.route(url, route => route.fulfill({ contentType: 'text/plain', body: 'Run 56' }))
  await page.setViewportSize({ width: 1280, height: 800 })
  await page.goto('/?screen=attention')
  const name = 'В GitHub Actions ошибка. Проверить gh?'
  const answer = page.getByRole('textbox', { name: 'Ответ · ' + name, exact: true })
  async function checkQuestion(parent) {
    const question = parent.getByRole('group', { name, exact: true })
    await expect(question.locator('strong')).toHaveText('ошибка')
    await expect(question.locator('code')).toHaveText('gh')
    const link = question.getByRole('link', { name: 'GitHub Actions' })
    await expect(link).toHaveAttribute('href', url)
    await expect(link).toHaveAttribute('rel', 'noopener noreferrer')
    const popup = page.waitForEvent('popup')
    await link.click()
    const tab = await popup
    await expect(tab).toHaveURL(url)
    await tab.close()
    await expect(answer).toHaveValue('Черновик')
    await expect(question.getByRole('radio')).not.toBeChecked()
    expect(calls).toEqual([])
  }
  const inbox = page.getByRole('region', { name: 'Запросы агентов' })
  await answer.fill('Черновик')
  await checkQuestion(inbox)
  await button(inbox.getByRole('article').filter({ has: answer }), 'Восстановление сессии').click()
  await page.setViewportSize({ width: 375, height: 812 })
  await checkQuestion(page.locator('.chat-body'))
})

test('the inbox shares an unsent answer with the conversation, including after a refresh of its data', async ({ page }) => {
  const calls = await fixture(page)
  await page.goto('/?screen=attention')
  await modeAnswer(page).fill('Свой вариант')
  await button(page.getByRole('main'), 'Восстановление сессии').click()
  await expect(modeAnswer(page)).toHaveValue('Свой вариант')
  await page.getByLabel('Только план').check()
  await page.getByRole('navigation').getByText('Требует внимания').click()
  await expect(page.getByLabel('Только план')).toBeChecked()
  await expect(modeAnswer(page)).toHaveValue('')
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect(page.getByLabel('Только план')).toBeChecked()
  await button(page, 'Ответить').click()
  await expect(page.getByText('Все запросы обработаны')).toBeVisible()
  expect(calls).toEqual([expect.objectContaining({ runId: 'j15', decisionId: 'd',
    decisionRevision: '9007199254740993', response: { kind: 'question', answers: { q: 'plan' } } })])
})

test('dismissal keeps a draft after an error and removes only the question across chat and inbox', async ({ page }) => {
  const calls = await fixture(page, true)
  const close = button(page, 'Закрыть вопрос без ответа')
  await page.route('**/api/chats/m/dismiss', route =>
    route.fulfill({ status: 503, json: { error: 'Ошибка закрытия вопроса' } }), { times: 1 })
  await page.goto('/?chat=m')
  await modeAnswer(page).fill('Не отправлять')
  await close.click()
  await expect(page.getByText('Ошибка закрытия вопроса')).toBeVisible()
  await page.getByRole('navigation').getByText('Требует внимания').click()
  await expect(modeAnswer(page)).toHaveValue('Не отправлять')
  let release
  const gate = new Promise(resolve => { release = resolve })
  await page.route('**/api/chats/m/dismiss', async route => {
    await gate
    return route.fallback()
  })
  await close.click()
  await button(page, 'Вернуться в чат').click()
  await expect(close).toBeDisabled()
  await expect(button(page, 'Ответить')).toBeDisabled()
  release()
  await expect(page.getByText('Проверяем оба варианта?')).toHaveCount(0)
  await expect(button(page, 'Разрешить')).toBeEnabled()
  await expect(page.getByText('Ответ на вопрос агента')).toHaveCount(0)
  await page.getByRole('navigation').getByText('Требует внимания').click()
  await expect(button(page, 'Отклонить')).toBeEnabled()
  await expect(close).toHaveCount(0)
  await expect(page.getByRole('article')).toHaveCount(1)
  expect(calls).toEqual([{ path: 'chats/m/dismiss', body: {
    runId: 'j2', generation: '7', decisionId: 'd', decisionRevision: '9007199254740993',
  } }])
})

test('a late answer survives an error and stays bound to its original run across inbox and chat', async ({ page }) => {
  const calls = await fixture(page, true)
  let first
  await page.route('**/api/chats/m/respond', route => {
    first = route.request().postDataJSON()
    return route.fulfill({ status: 503, json: { error: 'Ошибка отправки ответа' } })
  }, { times: 1 })
  await page.goto('/?chat=m')
  await expect(page.getByText('Агент работает')).toBeVisible()
  await expect(page.getByText(/может продолжать работу/)).toBeVisible()
  await page.getByLabel('Только план').check()
  await modeAnswer(page).fill('Текст ответа')
  await expect(page.getByLabel('Только план')).not.toBeChecked()
  await button(page, 'Ответить').click()
  await expect(page.getByText('Ошибка отправки ответа')).toBeVisible()
  await page.getByRole('navigation').getByText('Требует внимания').click()
  await expect(modeAnswer(page)).toHaveValue('Текст ответа')
  await expect(page.getByText(/может продолжать работу/)).toBeVisible()
  let release
  const gate = new Promise(resolve => { release = resolve })
  await page.route('**/api/chats/m/respond', async route => {
    await gate
    return route.fallback()
  })
  await button(page, 'Ответить').click()
  await button(page, 'Вернуться в чат').click()
  await expect(button(page, 'Ответить')).toBeDisabled()
  await expect(button(page, 'Закрыть вопрос без ответа')).toBeDisabled()
  await expect(modeAnswer(page)).toBeDisabled()
  release()
  await expect(page.getByText('Ответ на вопрос агента')).toBeVisible()
  await expect(button(page, 'Ответить')).toHaveCount(0)
  await expect(button(page, 'Разрешить')).toBeEnabled()
  expect(calls).toEqual([first])
  expect(first).toMatchObject({ runId: 'j2', generation: '7', decisionId: 'd', requestId: expect.any(String),
    response: { kind: 'question', answers: { q: 'Текст ответа' } } })
  await button(page, 'Отменить сообщение 1').click()
  await expect(button(page, 'Ответить')).toBeEnabled()
  await page.getByLabel('Только план').check()
  await button(page, 'Ответить').click()
  await expect(page.getByText('Ответ на вопрос агента')).toBeVisible()
  expect(calls).toHaveLength(2)
  expect(calls[1].requestId).not.toBe(first.requestId)
  expect(calls[1].response.answers.q).toBe('plan')
})

test('a rejected queued answer reopens without any poll seeing the question disappear', async ({ page }) => {
  const calls = await fixture(page, true)
  await page.route('**/api/chats/other', route => route.fulfill({ json: {
    chat: { id: 'other', title: 'Другой чат', status: 'idle' }, messages: [], queue: [],
  } }))
  await page.goto('/?chat=other')
  await expect(page.getByRole('heading', { name: 'Другой чат' })).toBeVisible()
  await page.getByRole('navigation').getByText('Требует внимания').click()
  await page.getByLabel('Только план').check()
  // The backend accepts the answer and then reopens the question immediately.
  // Hold the first fresh GET so the stale form must not allow a second POST.
  let release, first
  const gate = new Promise(resolve => { release = resolve })
  await page.route('**/api/attention', async route => { await gate; return route.fallback() })
  await page.route('**/api/chats/m/respond', route => {
    first = route.request().postDataJSON()
    return route.fulfill({ json: { state: 'queued' } })
  }, { times: 1 })
  await button(page, 'Ответить').click()
  await expect(page.getByText(/Ответ принят для следующего хода/)).toBeVisible()
  await expect(button(page, 'Ответить')).toHaveCount(0)
  release()
  await expect(button(page, 'Ответить')).toBeEnabled()
  await page.getByRole('article').filter({ hasText: 'Проверяем оба варианта?' })
    .getByRole('button', { name: 'Восстановление сессии' }).click()
  await expect(button(page, 'Ответить')).toBeEnabled()
  await page.getByLabel('Только план').check()
  await button(page, 'Ответить').click()
  await expect(page.getByText('Ответ на вопрос агента')).toBeVisible()
  expect(calls).toHaveLength(1)
  expect(calls[0].requestId).not.toBe(first.requestId)
  expect(calls[0]).toEqual({ ...first, requestId: calls[0].requestId })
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
