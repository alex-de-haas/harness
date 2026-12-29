import { expect, test } from '@playwright/test'

const target = { model: 'one', effort: 'medium', connectionId: 'conn', profileId: null }
const models = [
  { id: 'one', name: 'Model One', efforts: ['medium', 'high'] },
  { id: 'two', name: 'Model Two', efforts: [] },
]
const catalog = [
  { id: 'unavailable', provider: 'Offline', name: 'Legacy', ready: false, models: [], reason: 'Нет связи' },
  { id: 'conn', provider: 'Agent', name: 'Основной', ready: true, models },
]

test('mobile chat recovers from keyboard pan after dismissal', async ({ page }) => {
  await mock(page)
  await page.setViewportSize({ width: 430, height: 820 })
  await page.goto('/?chat=c1')
  const input = page.locator('.composer textarea')
  await input.focus()
  const main = page.locator('main')
  const bounds = () => main.evaluate(node => {
    const { top, bottom } = node.getBoundingClientRect()
    return [top, bottom]
  })
  await expect.poll(bounds).toEqual([0, 820])
  await page.evaluate(() => {
    Object.defineProperties(visualViewport, {
      height: { configurable: true, value: 370 },
      offsetTop: { configurable: true, value: 120 },
    })
    visualViewport.dispatchEvent(new Event('resize'))
  })
  await expect.poll(bounds).toEqual([120, 490])
  await input.blur()
  await page.evaluate(() => {
    // Keep a scrollable document to emulate Safari's leftover page offset.
    document.body.style.height = '1300px'
    window.scrollTo(0, 450)
    delete visualViewport.height
    delete visualViewport.offsetTop
    visualViewport.dispatchEvent(new Event('resize'))
  })
  await expect.poll(bounds).toEqual([0, 820])
  await expect.poll(() => page.evaluate(() => window.scrollY)).toBe(0)
  await expect(input).toBeInViewport()
})

async function mock(page) {
  const calls = []
  const chat = { ...target, id: 'c1', title: 'Проверка кэша', status: 'running', pendingCount: 1 }
  const history = {
    chat,
    messages: [
      { id: 'm1', role: 'user', text: 'Как растёт память на длинных историях?' },
      { id: 'm2', role: 'tool', text: 'read_file', durationMs: 120 },
      { id: 'm3', role: 'assistant', text: 'Подготовил выборку из **50 разговоров**. Сравниваю потребление памяти.' },
    ],
    queue: [{ id: 'j1', ...target, reason: 'Достигнут лимит одновременных запусков', text: 'Проверь нагрузку' }],
    pending: [{ runId: 'r1', generation: 'g1', id: 'd1', title: 'Разрешить действие?', revision: '9007199254740993', kind: 'approval' }],
  }
  const profiles = []
  const responses = {
    'auth/me': { active: true, userId: 'u1', appId: 'haas.harness', hostRole: 'host.admin' },
    chats: { chats: [chat] },
    'chats/c1': history,
    connections: { connections: catalog },
    profiles: { profiles },
    settings: { maxRuns: 4, instructions: '' },
  }
  await page.route('**/api/**', async route => {
    const req = route.request()
    const path = new URL(req.url()).pathname.slice(5)
    if (req.method() === 'GET') return route.fulfill({ json: responses[path] })
    const body = req.postDataJSON()
    const key = req.method() + ' ' + path
    calls.push({ key, body, marker: req.headers()['x-harness-request'] })
    if (key === 'POST chats/c1/stop') { chat.status = 'interrupted'; chat.paused = true }
    if (key === 'POST chats/c1/respond') history.pending = []
    if (key === 'DELETE chats/c1/queue/j1') history.queue = []
    if (key === 'DELETE chats/c1') responses.chats.chats = []
    if (key === 'PATCH chats/c1') chat.title = body.title
    if (key === 'POST profiles') profiles.push({ ...body, id: 'p' })
    if (key === 'DELETE profiles/p') profiles.length = 0
    return route.fulfill({ json: { id: 'c1', ok: true } })
  })
  return calls
}

const btn = (page, name) => page.getByRole('button', { name, exact: true })
const input = page => page.getByRole('textbox', { name: 'Сообщение' })

for (const width of [320, 1366]) {
  test('compact call history with partial totals at ' + width + 'px', async ({ page }) => {
    await mock(page)
    const lines = { additions: 14, deletions: 6 }
    const path = 'C:/Users/test/.hosty/core/development/trees/' + 'a'.repeat(64) + '/src/chat/Timeline.tsx'
    const edit = { text: 'FileChange', durationMs: 74, diagnosticId: 7, fileChanges: {
      fileCount: 1, partial: false, lines, files: [{ path, kind: 'update', lines }],
    } }
    const calls = [
      { text: 'mcp_1234567890abcdef__get_workspace', toolSource: 'core', durationMs: 78 },
      { text: 'Command', commandLabel: 'rg --files', durationMs: 89 }, edit,
      { text: 'Command', commandLabel: 'npm test', durationMs: 1600, failed: true, state: 'failed', retryId: 'run:tool:5' },
      { text: 'FileChange' },
      { text: 'Command', commandLabel: 'npm test', durationMs: 1120 },
      ...Array.from({ length: 27 }, () => ({ text: 'long_tool_name_'.repeat(5), durationMs: 108 })),
    ]
    const history = {
      chat: { ...target, id: 'c1', title: 'Проверка', status: 'idle' }, queue: [],
      messages: [
        { id: 'run', role: 'user', text: 'Проверь поиск' },
        ...calls.map((call, i) => ({ id: 'run:tool:' + i, role: 'tool', state: 'completed', ...call })),
        { id: 'run:result', role: 'assistant', text: 'Готово' },
      ],
    }
    await page.route('**/api/chats/c1', route => route.fulfill({ json: history }))
    let reads = 0
    await page.route('**/api/chats/c1/diagnostics/7', route => {
      reads++
      return route.fulfill({ json: { arguments: JSON.stringify({ changes: [{ path, diff: '@@ -1 +1 @@\n-old\n+new' }] }) } })
    })
    await page.setViewportSize({ width, height: 820 })
    await page.emulateMedia({ colorScheme: width === 320 ? 'dark' : 'light' })
    await page.goto((width === 320 ? '/assistant' : '/') + '?chat=c1')
    const heading = page.locator('.tool summary')
    await expect(heading).toContainText('Вызовы инструментов · 33')
    await expect(heading).toContainText('частично')
    await heading.press('Enter')
    const rows = page.locator('.call-row')
    await expect(rows).toHaveCount(33)
    await expect(heading).toBeInViewport()
    await expect(rows.first()).toContainText('get_workspace')
    await expect(rows.nth(2).locator('code')).toHaveText('Timeline.tsx')
    await expect(rows.nth(2)).not.toContainText('C:/Users/')
    await expect(rows.nth(2)).toContainText('+14')
    await expect(rows.nth(2)).not.toContainText('74 мс')
    await expect(rows.nth(3)).not.toHaveText(/Ошибка/)
    await expect(rows.nth(3).locator('[aria-label="Ошибка"]')).toBeVisible()
    await expect(rows.nth(4)).toContainText('Нет данных')
    expect(reads).toBe(0)
    await rows.nth(2).press('Enter')
    await expect(page.getByText(path, { exact: true })).toBeVisible()
    await expect(page.getByText('Фрагмент правки')).toBeVisible()
    await expect(page.getByText('74 мс')).toBeVisible()
    expect(reads).toBe(1)
    expect(await page.locator('.tool').evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true)
    await heading.evaluate(el => el.scrollIntoView({ block: 'start' }))
    await page.screenshot({path: 'test-results/calls-' + width + '.png'})
    await rows.nth(3).click()
    await page.getByRole('button', { name: 'Перейти к повторному запуску №6' }).click()
    await expect(rows.nth(5)).toBeFocused()
    await expect(rows.nth(5)).toHaveAttribute('aria-expanded', 'true')
    await page.keyboard.press('Escape')
    await expect(rows.nth(5)).toHaveAttribute('aria-expanded', 'false')
    await page.keyboard.press('Escape')
    await expect(rows.first()).toBeHidden()
  })
}

test('history and stop stay usable without a catalog, but disappear if access is revoked', async ({page}) => {
  await mock(page)
  await page.route('**/api/connections', route => route.fulfill({ status: 503, json: {error:'Нет ответа'} }))
  await page.goto('/?chat=c1')
  await expect(page.getByText('Как растёт память на длинных историях?')).toBeVisible()
  await expect(btn(page, 'Остановить агента')).toBeEnabled()
  await page.route('**/api/chats/c1', route => route.fulfill({
    status: 403, headers: { 'x-harness-access': 'revoked' }, json: { error: 'Доступ отозван' },
  }))
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect(btn(page, 'Войти через Core')).toBeVisible()
  await expect(page.getByText('Как растёт память на длинных историях?')).toHaveCount(0)
})

test('assistant keeps draft unsent, sends once on Enter, stays compact', async ({ page }) => {
  const calls = await mock(page)
  await page.setViewportSize({ width: 360, height: 740 })
  await page.goto('/assistant#draft=' + encodeURIComponent('Первый вопрос'))
  await expect(input(page)).toHaveValue('Первый вопрос')
  await expect(btn(page, 'Открыть меню')).toBeVisible()
  await expect(btn(page, 'Без профиля')).toBeVisible()
  await input(page).press('End')
  await input(page).press('Shift+Enter')
  await input(page).press('Control+Enter')
  expect(calls).toHaveLength(0)
  await input(page).press('Enter')
  await expect(page.getByText('Агент работает')).toBeVisible()
  expect(calls).toEqual([{ key: 'POST chats', marker: '1', body: { ...target, text: 'Первый вопрос\n', requestId: expect.any(String) } }])
  await expect(page.getByText('Достигнут лимит одновременных запусков')).toBeVisible()
  await expect(page.getByRole('navigation')).toHaveCount(0)
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(360)
  await page.screenshot({path: 'test-results/mobile.png'})
})

test('Shell draft is editable, local to its chat, and sent only on request', async ({ page }) => {
  const calls = await mock(page)
  const chat = { id: 'shell', title: 'Вопрос из Shell', status: 'idle', connectionId: '', model: '', profileId: null, effort: null }
  const history = { chat, messages: [], queue: [], draft: { appIds: ['one.app', 'another.app'], prompt: 'Проверить настройки' } }
  await page.route('**/api/chats/shell', route => route.fulfill({ json: history }))
  await page.route('**/api/chats/shell/messages', async route => {
    Object.assign(chat, target)
    delete history.draft
    await route.fallback()
  })

  await page.goto('/assistant?chat=shell')
  await expect(input(page)).toHaveValue('@one.app\n@another.app\nПроверить настройки')
  await expect(btn(page, 'Без профиля')).toBeVisible()
  await expect(btn(page, 'Отправить')).toBeEnabled()
  await expect(page.getByText('Новый исполнитель')).toHaveCount(0)
  await input(page).fill('@one.app\nМой текст')
  await expect(page.getByText('Черновик из приложения')).toBeVisible()
  await btn(page, 'Развернуть в Harness').click()
  await expect(page).toHaveURL(/\/?\?chat=shell$/)
  await expect(input(page)).toHaveValue('@one.app\nМой текст')
  const poll = page.waitForResponse('**/api/chats/shell')
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await poll
  await expect(input(page)).toHaveValue('@one.app\nМой текст')
  await page.goto('/assistant?chat=c1')
  await expect(input(page)).toHaveValue('')
  await page.goto('/assistant?chat=shell')
  await expect(input(page)).toHaveValue('@one.app\nМой текст')
  await input(page).clear()
  await page.reload()
  await expect(input(page)).toHaveValue('')
  await expect(btn(page, 'Отправить')).toBeDisabled()
  expect(calls).toHaveLength(0)

  await input(page).fill('Только этот текст')
  await btn(page, 'Отправить').click()
  await expect(input(page)).toHaveValue('')
  await page.reload()
  await expect(input(page)).toHaveValue('')
  expect(calls).toEqual([{ key: 'POST chats/shell/messages', marker: '1', body: {
    ...target, text: 'Только этот текст', context: 'none', requestId: expect.any(String),
  } }])
})

test('model picker supports keyboard selection, unavailable connections and a narrow dialog', async ({ page }) => {
  await mock(page)
  await page.setViewportSize({ width: 360, height: 740 })
  await page.goto('/')
  await btn(page, 'Agent · Основной · Model One · medium').click()
  const modal = page.getByRole('dialog', { name: 'Выбор модели' })
  const fields = modal.getByRole('combobox')
  await expect(fields).toHaveText(['Agent', 'Основной', 'Model One', 'Среднее'])
  await expect(modal.locator('[data-slot=select-trigger]')).toHaveCount(4)
  expect(await modal.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true)
  const effort = modal.getByRole('combobox', { name: 'Уровень рассуждения' })
  await effort.press('Enter')
  await expect(page.getByRole('option', { name: 'Среднее' })).toBeFocused()
  await page.keyboard.press('ArrowDown')
  await expect(page.getByRole('option', { name: 'Высокое' })).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(effort).toHaveText('Высокое')
  await modal.getByRole('combobox', { name: 'Провайдер' }).click()
  await page.getByRole('option', { name: 'Offline' }).click()
  await expect(modal.getByRole('combobox', { name: 'Модель' })).toBeDisabled()
  await expect(btn(modal, 'Применить')).toBeDisabled()
  await modal.getByRole('combobox', { name: 'Провайдер' }).click()
  await page.getByRole('option', { name: 'Agent' }).click()
  await expect(effort).toHaveText('Среднее')
  await expect(btn(modal, 'Применить')).toBeEnabled()
})

for (const [view, width] of [['/assistant', 360], ['/', 1366]]) {
  test(`edit a queued follow-up and send plain text to the running agent at ${width}px`, async ({ page }) => {
    const calls = await mock(page)
    const chat = { ...target, id: 'c1', title: 'Проверка', status: 'running' }
    const text = 'Уточни детали текущей задачи. '.repeat(5)
    const history = {
      chat, messages: [{ id: 'prompt', role: 'user', text: 'Начни проверку' }],
      queue: [{ id: 'j1', ...target, text, editable: true, awaitingLiveInput: true, reason: 'Ожидает запуска', context: 'none' }],
      liveInput: false,
    }
    await page.route('**/api/chats/c1', route => route.fulfill({ json: history }))
    await page.route('**/api/chats/c1/queue/j1/edit', async route => {
      history.queue = []
      history.liveInput = true
      await route.fallback()
    })
    await page.setViewportSize({ width, height: 760 })
    await page.goto(view + '?chat=c1')
    const edit = btn(page, 'Редактировать сообщение 1')
    await expect(page.getByText('Агент пока не принимает сообщения')).toBeVisible()
    await expect(edit).toBeVisible()
    await expect(btn(page, 'Отменить сообщение 1')).toBeInViewport()
    expect(await page.locator('.turn-queue li').evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true)
    await edit.press('Enter')
    await expect(page.locator('.turn-queue')).toHaveCount(0)
    await expect(input(page)).toBeFocused()
    await expect(input(page)).toHaveValue(text)
    await expect(btn(page, 'Отправить')).toHaveAttribute('title', 'Отправить')
    expect(calls.map(c => c.key)).toEqual(['POST chats/c1/queue/j1/edit'])
    await page.reload()
    await expect(input(page)).toHaveValue(text)
    await input(page).fill('Добавь проверку')
    await input(page).press('Enter')
    await expect(input(page)).toHaveValue('')
    expect(calls[1]).toEqual({
      key: 'POST chats/c1/messages', marker: '1',
      body: { ...target, requestId: expect.any(String), text: 'Добавь проверку', context: 'none' },
    })
    expect(calls).toHaveLength(2)
  })
}

test('recover a queued edit in the sidebar after losing the receipt, reloading and reconnecting', async ({ page }) => {
  const calls = await mock(page)
  const history = {
    chat: { ...target, id: 'c1', title: 'Проверка', status: 'running' }, messages: [],
    queue: [{ id: 'j1', ...target, text: 'Уточни детали', editable: true, reason: 'Ожидает запуска' }],
  }
  const attempts = []
  let online = false
  await page.route('**/api/chats/c1', route => route.fulfill({ json: history }))
  await page.route('**/api/chats/c1/queue/j1/edit', async route => {
    attempts.push(route.request().postDataJSON().requestId)
    history.queue = []
    if (!online) return route.abort('connectionreset')
    return route.fulfill({ json: { ok: true } })
  })
  await page.setViewportSize({ width: 360, height: 760 })
  await page.goto('/assistant?chat=c1')
  await btn(page, 'Редактировать сообщение 1').click()
  await expect(btn(page, 'Повторить')).toBeVisible()
  await expect(input(page)).not.toBeEditable()
  await expect(btn(page, 'Отправить')).toBeDisabled()
  await page.reload()
  await expect(btn(page, 'Повторить')).toBeVisible()
  await expect(page.locator('.turn-queue')).toHaveCount(0)
  online = true
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect(input(page)).toHaveValue('Уточни детали')
  await expect(input(page)).toBeEditable()
  expect(attempts[0]).toBeTruthy()
  expect(new Set(attempts).size).toBe(1)
  expect(calls).toEqual([])
})

test('running chat, switch, decision, stop, cancel', async ({ page }) => {
  const calls = await mock(page)
  await page.goto('/?chat=c1')
  await expect(page.getByText('Агент работает')).toBeVisible()
  await page.screenshot({path: 'test-results/desktop.png'})
  await page.getByText('Вызовы инструментов', {exact:false}).click()
  await expect(page.getByText('read_file')).toBeVisible()
  await btn(page, 'Разрешить').click()
  await expect(btn(page, 'Разрешить')).toHaveCount(0)
  expect(calls[0].body).toMatchObject({ runId: 'r1', generation: 'g1', decisionId: 'd1', decisionRevision: '9007199254740993',
    response: { kind: 'approval', decision: 'allow' } })
  await btn(page, 'Agent · Основной · Model One · medium').click()
  await page.getByLabel('Модель').click()
  await page.getByRole('option', { name: 'Model Two', exact: true }).click()
  await btn(page, 'Применить').click()
  await page.getByLabel('Новый исполнитель').click()
  await page.getByRole('option', { name: 'Последний ответ', exact: true }).click()
  await input(page).fill('Проверь ещё раз')
  await btn(page, 'Отправить').click()
  await expect.poll(() => calls[1]?.body).toMatchObject({ ...target, model: 'two', effort: null, context: 'last', text: 'Проверь ещё раз' })
  await btn(page, 'Остановить агента').click()
  await expect(btn(page, 'Продолжить')).toBeVisible()
  await btn(page, 'Отменить сообщение 1').click()
  await expect(btn(page, 'Продолжить')).toHaveCount(0)
  expect(calls.at(-1)).toMatchObject({ key: 'DELETE chats/c1/queue/j1', marker: '1' })
})

test('retry a confirmed unsent turn on mobile without sending the draft or resuming other queued work', async ({ page }) => {
  const calls = await mock(page)
  const chat = { ...target, id: 'c1', title: 'Проверка', status: 'error', paused: true }
  const prompt = {
    id: 'original', role: 'user', text: 'Изучи файл', failed: true, retryable: false,
    files: [{ id: 'f', name: 'input.txt', sizeBytes: 120, mediaType: 'text/plain' }],
    failureReason: 'Не удалось подготовить рабочую область.',
  }
  const history = { chat, messages: [prompt], queue: [{ id: 'j1', ...target, text: 'Дальше', reason: '' }] }
  await page.route('**/api/chats/c1', route => route.fulfill({ json: history }))
  await page.route('**/api/chats/c1/queue/j1', async route => {
    history.queue = []
    prompt.retryable = true
    await route.fallback()
  })
  await page.route('**/api/chats/c1/messages/original/retry', async route => {
    prompt.retryable = false
    chat.paused = false
    chat.status = 'running'
    await route.fallback()
  })

  await page.setViewportSize({ width: 360, height: 740 })
  await page.goto('/?chat=c1')
  await input(page).fill('Незавершённый черновик')
  const retry = btn(page, 'Отправить повторно')
  await expect(page.getByText('Сообщение не отправлено.')).toHaveCount(1)
  await expect(page.getByText(prompt.failureReason)).toBeVisible()
  await expect(page.getByText(/«Продолжить» отправит только сообщения в очереди/)).toBeVisible()
  await expect(retry).toHaveCount(0)
  await btn(page, 'Отменить сообщение 1').click()
  await expect(retry).toBeVisible()
  await expect(btn(page, 'input.txt')).toBeVisible()
  expect(await page.locator('.user-message').evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true)
  await retry.click()
  await expect(page.getByText('Агент работает')).toBeVisible()
  await expect(retry).toHaveCount(0)
  await expect(input(page)).toHaveValue('Незавершённый черновик')
  expect(calls.map(c => c.key)).toEqual(['DELETE chats/c1/queue/j1', 'POST chats/c1/messages/original/retry'])
  expect(calls[1].body).toEqual({ requestId: expect.any(String) })
})

test('an automatic stop offers an editable check first, without resending the command or starting a queue', async ({ page }) => {
  const calls = await mock(page)
  const chat = { ...target, id: 'c1', title: 'Проверка', status: 'interrupted', paused: true }
  const history = {
    chat, messages: [{ id: 'original', role: 'user', text: 'Измени файл' }],
    automaticStop: { reason: 'Агент потерял доступ к рабочей области.', canContinue: true },
    queue: [{ id: 'j1', ...target, text: 'Дальше', reason: '' }],
  }
  await page.route('**/api/chats/c1', route => route.fulfill({ json: history }))
  await page.route('**/api/chats/c1/queue/j1', async route => {
    history.queue = []
    history.automaticStop.canContinue = false
    await route.fallback()
  })
  await page.setViewportSize({ width: 360, height: 740 })
  await page.goto('/?chat=c1')
  const prepare = btn(page, 'Подготовить сообщение')
  await expect(page.getByText(history.automaticStop.reason, { exact: false })).toBeVisible()
  await expect(btn(page, 'Продолжить очередь')).toBeVisible()
  await expect(prepare).toHaveCount(0)
  await btn(page, 'Отменить сообщение 1').click()
  await expect(page.getByText(/проверьте исходное задание/)).toBeVisible()
  await expect(prepare).toHaveCount(0)
  await input(page).fill('Мой черновик')
  history.automaticStop.canContinue = true
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect(page.getByText(/проверьте исходное задание/)).toHaveCount(0)
  await expect(prepare).toHaveCount(0)
  await input(page).fill('')
  await prepare.click()
  await expect(input(page)).toHaveValue(/^Сначала проверь текущее состояние задачи/)
  expect(calls.map(c => c.key)).toEqual(['DELETE chats/c1/queue/j1'])
  await input(page).fill('Проверь текущее состояние без изменений')
  await btn(page, 'Отправить').click()
  await expect.poll(() => calls[1]?.key).toBe('POST chats/c1/messages')
  expect(calls[1].body.text).toBe('Проверь текущее состояние без изменений')
})

for (const width of [390, 1440]) test(`allow agents to read and edit without allowing launch at ${width}px`, async ({ page }) => {
  const calls = await mock(page)
  await page.setViewportSize({ width, height: 850 })
  await page.goto('/')
  if (width === 390) await btn(page, 'Открыть меню').click()
  await btn(page, 'Настройки').click()
  const settings = page.getByRole('region', { name: 'Настройки' })
  await btn(settings, 'Создать').click()
  await page.getByLabel('Название профиля').fill('Редактор')
  const edit = settings.getByRole('checkbox', { name: /читать и редактировать профиль/ })
  await expect(edit).not.toBeChecked()
  await edit.focus()
  await edit.press('Space')
  await expect(edit).toBeChecked()
  await expect(settings.getByRole('checkbox', { name: /запускать этот профиль/ })).not.toBeChecked()
  expect(await settings.evaluate(el => el.scrollWidth <= el.clientWidth && document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  await btn(settings, 'Сохранить').click()
  await expect.poll(() => calls[0]?.body).toMatchObject({ name: 'Редактор', mcpEdit: true, mcpLaunch: false })
})

for (const width of [390, 1440]) test(`stale profile saves keep the local draft at ${width}px`, async ({ page }) => {
  await mock(page)
  let profile = { ...target, id: 'p', revision: 1, name: 'Редактор', instructions: 'Исходный текст', mcpEdit: true, mcpLaunch: true }
  await page.route('**/api/profiles', route => route.fulfill({ json: { profiles: [profile] } }))
  await page.route('**/api/profiles/p', async route => {
    expect(route.request().postDataJSON().expectedRevision).toBe(1)
    profile = { ...profile, revision: 2, instructions: 'Версия агента', mcpLaunch: false }
    await route.fulfill({ status: 409, json: { error: 'Профиль изменился.' } })
  })
  await page.setViewportSize({ width, height: 850 })
  await page.goto('/')
  if (width === 390) await btn(page, 'Открыть меню').click()
  await btn(page, 'Настройки').click()
  const settings = page.getByRole('region', { name: 'Настройки' })
  const instructions = settings.getByLabel('Инструкции профиля')
  await instructions.fill('Черновик')
  await btn(settings, 'Сохранить').click()
  const reload = btn(settings, 'Загрузить новую версию')
  await expect(reload).toBeVisible()
  await expect(instructions).toHaveValue('Черновик')
  await expect(btn(settings, 'Сохранить')).toBeDisabled()
  expect(await settings.evaluate(el => el.scrollWidth <= el.clientWidth && document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  await reload.click()
  await expect(instructions).toHaveValue('Версия агента')
  await expect(settings.getByRole('checkbox', { name: /запускать этот профиль/ })).not.toBeChecked()
})

test('profile is opt-in and removable', async ({ page }) => {
  const calls = await mock(page)
  await page.goto('/')
  await btn(page, 'Настройки').click()
  await btn(page.getByRole('region', { name: 'Настройки' }), 'Создать').click()
  await page.getByLabel('Название профиля').fill('Архитектор')
  await expect(page.getByRole('checkbox', { name: /читать и редактировать профиль/ })).not.toBeChecked()
  await page.getByRole('checkbox', { name: /запускать этот профиль/ }).check()
  await btn(page, 'Сохранить').click()
  await page.getByRole('button', { name: /Архитектор/ }).click()
  await btn(page, 'Удалить').click()
  expect(calls[0].body).toEqual({ connectionId: 'conn', name: 'Архитектор', instructions: '', mcpLaunch: true, mcpEdit: false, model: 'one', effort: 'medium' })
  await btn(page, 'Удалить').click()
  await expect(page.getByText('Архитектор')).toHaveCount(0)
  await expect.poll(() => calls.at(-1)?.key).toBe('DELETE profiles/p')
})

test('rename and delete a running chat from its context menu', async ({ page }) => {
  const calls = await mock(page)
  await page.goto('/?chat=c1')
  await page.getByRole('navigation').getByText('Проверка кэша').click({ button: 'right' })
  await page.getByRole('menuitem', {name:'Переименовать'}).click()
  await page.getByLabel('Название', {exact:true}).fill('Тест')
  await btn(page, 'Сохранить').click()
  await page.getByRole('navigation').getByText('Тест').click({ button: 'right' })
  await page.getByRole('menuitem', {name:'Удалить'}).click()
  expect(calls).toHaveLength(1)
  await btn(page, 'Остановить и удалить').click()
  await expect(page.getByText('С чего начнём?')).toBeVisible()
  expect(calls.map(c => c.key)).toEqual(['PATCH chats/c1','POST chats/c1/stop','DELETE chats/c1'])
})

test('Core intent signs in through a cross-origin popup bound to the app', async ({page, context, baseURL}) => {
  await mock(page)
  let loggedIn = false
  let challenge
  const origin = 'http://127.0.0.1:5258'
  await page.route('**/api/auth/me', route => loggedIn ? route.fallback() : route.fulfill({ status: 401, json: {} }))
  await page.route('**/api/config', route => route.fulfill({ json: { appId: 'haas.harness', coreOrigin: origin, protocol: 2 } }))
  await context.route(origin + '/api/apps/haas.harness/sign-in-intent', route => {
    const form = route.request().postDataJSON()
    expect(route.request().headers().origin).toBe(baseURL)
    expect(form.responseMode).toBe('web_message')
    expect(form.codeChallengeMethod).toBe('S256')
    expect(form.state).toMatch(/^[a-f0-9]{64}$/)
    challenge = form.codeChallenge
    const message = { type: 'hosty:app-auth-code', state: form.state, code: 'grant' }
    return route.fulfill({ contentType: 'text/html', body:
      '<script>opener.postMessage(' + JSON.stringify(message) + ', "' + baseURL + '"); window.close()</script>' })
  })
  await page.route('**/api/auth/exchange', async route => {
    const {createHash} = await import('node:crypto')
    const body = route.request().postDataJSON()
    expect(body.code).toBe('grant')
    expect(createHash('sha256').update(body.codeVerifier).digest('base64url')).toBe(challenge)
    loggedIn = true
    await route.fulfill({ json: { accessToken: 'test-only' } })
  })
  await page.goto('/')
  await btn(page, 'Войти через Core').click()
  await expect(btn(page, 'Без профиля')).toBeVisible()
})
