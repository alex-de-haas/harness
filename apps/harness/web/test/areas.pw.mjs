import { expect, test } from '@playwright/test'

const btn = (page, name) => page.getByRole('button', { name, exact: true })
const item = (page, name) => page.getByRole('menuitem', { name, exact: true })
const url = 'https://github.com/acme/demo/pull/42'
const target = { model: 'one', effort: null, connectionId: 'conn', profileId: null }

async function mock(page, { missingInCore = false } = {}) {
  const calls = []
  const chat = { ...target, id: 'c', title: 'Вопрос', status: 'idle' }
  const main = { ...target, id: 'chat', title: 'Активная сессия', status: missingInCore ? 'idle' : 'running', workspaceId: 'w', pendingCount: 2 }
  const area = { id: 'w', title: 'Редактор', pinned: true, completed: false, coreId: 'core' }
  const state = { chats: [chat, main], workspaces: [area] }
  const environments = [{ id: 'env', revision: 1, state: 'running', label: 'Staging', previewUrl: 'http://localhost:7890' }]
  const receipt = { freshness: 'fresh', completeness: 'complete' }
  const open = {
    title: 'Update UI', url, repositoryId: 'r', number: 42, state: 'open', author: 'A', receipt,
    checks: { total: 2, completeness: 'complete', items: [{ state: 'passed' }, { state: 'running' }] },
  }
  const pulls = {
    receipt, items: [open, { ...open, title: 'Bump React', author: 'dependabot[bot]', number: 43, url: url + '3' }],
    repositories: [{ id: 'r', name: 'acme/demo' }],
    hasHistory: true, linked: [{ url, workspaceId: 'w' }],
    cursor: 'next',
  }
  const historical = { url: url + '1', workspaceId: 'w', historical: true, observation: { title: 'Old', state: 'merged' } }
  const tree = {
    id: 't', repository: 'acme/demo.git', branch: 'feat/design', apps: [{ appId: 'app', name: 'Demo', installed: true }],
    observation: { local: { fileCount: 3, lineStats: { additions: 20, deletions: 1 } } },
    pullRequests: [{ url, observation: { title: 'Update UI', state: 'open' } }, historical],
  }
  const detail = {
    workspace: area, environments, detail: { worktrees: [tree] },
    applications: { env: { apps: [{ id: 'app', displayName: 'Demo', runtimeState: 'running' }] } }, activations: [],
  }
  const responses = {
    'auth/me': { active: true, userId: 'u1', appId: 'haas.harness', hostRole: 'host.admin' },
    chats: state, connections: { connections: [{ id: 'conn', provider: 'Test', name: 'Main', models: [{ id: 'one', name: 'Model', efforts: [] }] }] },
    profiles: { profiles: [] }, pulls, 'pulls/events': { changed: false },
    'pulls/linked': { linked: [...pulls.linked, historical], linkedUnavailable: false },
    'workspaces/w': detail, 'workspace-apps': { apps: [{ id: 'app', name: 'Demo' }] },
    'workspaces/w/delete/details': missingInCore ? { localOnly: true } : {
      trees: [{ ...tree, changedFiles: ['a'], untrackedFiles: [], unmergedCommits: 1 }], resources: environments.map(e => ({ id: e.id, name: e.label })),
      returnTargets: [{ key: 'key', name: 'Demo', replacement: 'Release' }],
    },
  }
  await page.route('**/api/**', async route => {
    const req = route.request()
    const { pathname, search } = new URL(req.url())
    const path = pathname.slice(5)
    const send = json => route.fulfill({ json })
    if (req.method() === 'GET') {
      if (path.startsWith('chats/')) return send({ chat: state.chats.find(chat => chat.id === path.slice(6)), messages: [], queue: [] })
      if (path === 'pulls' && search === '?cursor=next')
        return send({ receipt, items: [{ ...open, title: 'More', number: 44, url: url + '4' }] })
      return send(responses[path] ?? {})
    }
    const body = req.postDataJSON()
    calls.push({ path, body })
    if (path === 'workspaces') {
      const area = { id: 'new', title: body.title }
      state.workspaces.push(area)
      if (body.chatId) chat.workspaceId = 'new'
      responses['workspaces/new'] = { workspace: area, environments: [], applications: {}, activations: [] }
      return send({ id: 'new' })
    }
    if (path === 'workspaces/new/repositories') responses['workspaces/new'].detail = { worktrees: [tree] }
    if (path === 'workspaces/w') {
      if (body.chatId) chat.workspaceId = 'w'
      else Object.assign(area, body)
    }
    if (path === 'chats') {
      state.chats.push({ id: 'second', title: body.text, status: 'idle', ...body })
      return send({ id: 'second' })
    }
    if (path === 'workspaces/w/activation/plan')
      return send({ plan: { participants: [{ id: 'app', kind: 'app', selected: true, name: 'Demo' }] },
        planDigest: 'digest', consequences: ['Тест переключения'] })
    if (path === 'workspaces/w/activation/apply') detail.activations = [{ id: 'act', phase: 'active', apps: ['app'] }]
    if (path === 'workspaces/w/activation/return') detail.activations = []
    if (path === 'workspaces/w/environments')
      environments.push({ label: body.label, state: 'stopped', revision: 1, id: 'preview' })
    if (path === 'workspaces/w/environments/preview/start')
      Object.assign(environments.find(env => env.id === 'preview'), { state: 'running', revision: 2 })
    if (path === 'workspaces/w/environments/env/stop') Object.assign(environments[0], { state: 'stopped', revision: 2 })
    if (path === 'workspaces/w/environments/env/finish') environments.length = 0
    if (path === 'chats/chat/stop') main.status = 'interrupted'
    if (path === 'workspaces/w/delete') {
      if (!body.localOnly && calls.filter(call => call.path === path).length === 1) return send({ ok: false, state: 'pending', requestId: body.requestId })
      state.workspaces = []
      state.chats = [chat]
    }
    return send({ ok: true })
  })
  return calls
}

async function progressFixture(page) {
  const calls = await mock(page)
  const workspace = { id: 'w', title: 'История изменений', coreId: 'core' }
  const chats = [
    { ...target, id: 'tests', title: 'Проверка синхронизации', workspaceId: 'w', status: 'idle' },
    { ...target, id: 'ui', title: 'Интерфейс сравнения', workspaceId: 'w', status: 'idle' },
  ]
  await page.route('**/api/chats', route => route.fulfill({ json: { workspaces: [workspace], chats } }))
  await page.route('**/api/chats/*', route => route.fulfill({ json: {
    chat: chats.find(chat => route.request().url().endsWith('/' + chat.id)), messages: [], queue: [],
  } }))
  const progress = {
    goal: 'Сравнение версий документа', updatedAt: '2026-12-17T14:37:00Z',
    steps: [
      { id: 'a', title: 'Определить сценарии сравнения', phase: 'Подготовка', status: 'completed', result: 'Проверены три сценария' },
      { id: 'b', title: 'Добавить историю версий', phase: 'Подготовка', status: 'completed', result: 'Версии сохраняются' },
      { id: 'c', title: 'Подсветить правки в тексте', phase: 'Реализация', status: 'in_progress',
        updatedAt: '2026-12-17T14:35:00Z', actor: { chatId: 'ui', chatTitle: chats[1].title, sessionId: 's1' } },
      { id: 'd', title: 'Проверить слияние изменений', phase: 'Реализация', status: 'in_progress',
        updatedAt: '2026-12-17T14:37:00Z', actor: { chatId: 'tests', chatTitle: chats[0].title, sessionId: 's2' } },
      { id: 'e', title: 'Восстановить старую версию', phase: 'Реализация', status: 'waiting_for_input',
        result: 'У документа есть несохранённые правки.', nextAction: 'Выбрать, сохранять ли черновик перед восстановлением.' },
      { id: 'f', title: 'Проверить на телефоне', phase: 'Проверка', status: 'pending' },
    ],
  }
  const state = { payload: { progress, allocation: 'one' }, failure: false }
  await page.route('**/api/workspaces/w/progress', route => state.failure
    ? route.fulfill({ status: 503, json: { error: 'Offline' } })
    : route.fulfill({ json: state.payload }))
  return { state, calls }
}

test('sidebar moves workspaces with activity and keeps the selected workspace expanded', async ({ page }) => {
  await mock(page)
  const workspaces = [
    { id: 'done', title: 'Архив', completed: true, pinned: true },
    { id: 'idle', title: 'План', completed: false, pinned: false },
    { id: 'w', title: 'Редактор', completed: false, pinned: false },
  ]
  const chat = { ...target, id: 'chat', title: 'Проверка', workspaceId: 'w', status: 'running' }
  await page.route('**/api/chats', route => route.fulfill({ json: { workspaces, chats: [chat] } }))
  await page.goto('/?workspace=w')
  const nav = page.getByRole('navigation')
  const rows = nav.locator('.nav-folder-link')
  const member = nav.getByText('Проверка', { exact: true })
  await expect(rows).toHaveText(['Редактор', 'План', 'Архив'])
  await expect(member).toBeVisible()

  chat.status = 'idle'
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect(rows).toHaveText(['План', 'Редактор', 'Архив'])
  await expect(member).toBeVisible()

  workspaces[2].completed = true
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect(rows).toHaveText(['План', 'Архив', 'Редактор'])
  await expect(member).toBeVisible()
})

test('workspace details open alongside a workspace or its chat and respect manual choices', async ({ page }) => {
  await mock(page)
  await page.goto('/?workspace=w')
  const nav = page.getByRole('navigation')
  const details = page.getByText('feat/design')
  const toggle = btn(page, 'Рабочая область')
  await expect(details).toBeVisible()
  await toggle.click()
  const refreshed = page.waitForResponse('**/api/chats')
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await refreshed
  await expect(details).toBeHidden()
  await nav.getByText('Активная сессия').click()
  await expect(details).toBeVisible()
  await btn(page, 'Закреплённые сообщения · 0').click()
  await expect(page.getByText('Закреплено · 0')).toBeVisible()
  await expect(details).toBeHidden()
  await toggle.click()
  await expect(details).toBeVisible()
  await nav.getByText('Вопрос').click()
  await expect(page.getByRole('heading', { name: 'Вопрос' })).toBeVisible()
  await expect(details).toBeHidden()
})

test('workspace chats stay unobstructed when details would cover the conversation', async ({ page }) => {
  await mock(page)
  await page.setViewportSize({ width: 390, height: 800 })
  await page.goto('/?chat=chat')
  const toggle = btn(page, 'Рабочая область')
  await expect(toggle).toHaveAttribute('aria-expanded', 'false')
  await toggle.click()
  await expect(page.getByRole('dialog', { name: 'Рабочая область' })).toBeVisible()
  await btn(page, 'Закрыть панель').click()
  await expect(toggle).toHaveAttribute('aria-expanded', 'false')
})

test('workspace progress shows parallel work and results without changing the workspace', async ({ page }, testInfo) => {
  await page.setViewportSize({ width: 1440, height: 920 })
  const { calls } = await progressFixture(page)
  await page.goto('/?chat=tests&panel=area')
  const plan = page.getByRole('region', { name: 'Прогресс работы' })
  await expect(plan.getByRole('progressbar')).toHaveAttribute('aria-valuenow', '2')
  await expect(plan.getByText('В работе · 2')).toBeVisible()
  await expect(plan.locator('time')).toHaveAttribute('datetime', '2026-12-17T14:37:00Z')
  const restore = btn(plan, 'Восстановить старую версию')
  await expect(restore).toHaveAttribute('aria-expanded', 'false')
  await expect(plan.getByText('Нужен ответ', { exact: true })).toBeVisible()
  await expect(plan.getByText('У документа есть несохранённые правки.')).toBeHidden()
  await expect(plan.getByText(/Выбрать, сохранять ли черновик/)).toBeHidden()
  await expect(plan.getByText('Определить сценарии сравнения')).toBeHidden()
  await expect(plan.getByText('Проверить на телефоне')).toBeHidden()
  await page.evaluate(() => document.fonts.ready)
  await page.locator('.workspace-detail').screenshot({ path: testInfo.outputPath('progress.png') })
  await restore.click()
  await expect(plan.getByText('У документа есть несохранённые правки.')).toBeVisible()
  await expect(plan.getByText(/Выбрать, сохранять ли черновик/)).toBeVisible()
  await plan.getByText('Подготовка').click()
  await plan.getByText('Определить сценарии сравнения').click()
  await expect(plan.getByText('Проверены три сценария')).toBeVisible()
  await btn(plan, 'Открыть чат «Интерфейс сравнения»').click()
  await expect(page.getByRole('heading', { name: 'Интерфейс сравнения' })).toBeVisible()
  await expect(plan).toBeVisible()
  await plan.getByRole('button', { name: /Прогресс/ }).click()
  await expect(plan.getByText('Подсветить правки в тексте')).toBeHidden()
  await expect(plan.getByRole('progressbar')).toBeVisible()
  expect(calls).toEqual([])
})

test('progress expands each started, unfinished phase by default', async ({ page }) => {
  const { state } = await progressFixture(page)
  const steps = [
    { id: 'a', title: 'Выбрать формат', phase: 'План', status: 'completed' },
    { id: 'b', title: 'Согласовать макет', phase: 'План', status: 'completed' },
    { id: 'c', title: 'Уточнить сроки', phase: 'План', status: 'pending' },
    { id: 'd', title: 'Добавить историю', phase: 'Разработка', status: 'pending' },
    { id: 'e', title: 'Проверить на телефоне', phase: 'Проверка', status: 'pending' },
  ]
  state.payload.progress.steps = steps
  await page.goto('/?chat=tests')
  const plan = page.getByRole('region', { name: 'Прогресс работы' })
  await expect(plan.getByText('Уточнить сроки')).toBeVisible()
  await expect(plan.getByText('Добавить историю')).toBeHidden()
  await expect(plan.getByText('Проверить на телефоне')).toBeHidden()
  await plan.getByText('Проверка').click()
  await expect(plan.getByText('Проверить на телефоне')).toBeVisible()

  steps[2].status = 'in_progress'
  steps[3].status = 'in_progress'
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect(plan.getByText('В работе · 2')).toBeVisible()
  await expect(plan.getByText('Уточнить сроки')).toBeVisible()
  await expect(plan.getByText('Добавить историю')).toBeVisible()
  await expect(plan.getByText('Проверить на телефоне')).toBeVisible()

  steps[2].status = 'skipped'
  Object.assign(steps[3], { status: 'blocked', result: 'Нет доступа', nextAction: 'Запросить права' })
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect(plan.getByText('Заблокировано · 1')).toBeVisible()
  await expect(plan.getByText('Уточнить сроки')).toBeHidden()
  const blocked = btn(plan, 'Добавить историю')
  await expect(blocked).toBeVisible()
  await expect(blocked).toHaveAttribute('aria-expanded', 'false')
  await expect(plan.getByText('Заблокировано', { exact: true })).toBeVisible()
  await expect(plan.getByText('Нет доступа')).toBeHidden()
  await expect(plan.getByText('Запросить права')).toBeHidden()
  await blocked.click()
  await expect(plan.getByText('Нет доступа')).toBeVisible()
  await expect(plan.getByText('Запросить права')).toBeVisible()
  await blocked.click()
  await expect(plan.getByText('Нет доступа')).toBeHidden()
  await expect(plan.getByText('Запросить права')).toBeHidden()
})

test('progress reflects new and closed plans, recovers from errors and forgets absent plans', async ({ page }) => {
  const { state } = await progressFixture(page)
  const progress = state.payload.progress
  state.payload.progress = null
  await page.goto('/?chat=tests&panel=area')
  const plan = page.getByRole('region', { name: 'Прогресс работы' })
  await expect(page.getByText('Репозитории и PR')).toBeVisible()
  await expect(plan).toHaveCount(0)
  async function refresh() { await page.evaluate(() => window.dispatchEvent(new Event('online'))) }
  progress.steps = [
    { id: 'a', title: 'Проверить данные', status: 'blocked', result: 'Нет доступа', nextAction: 'Запросить права',
      actor: { sessionId: '12345678-unknown' } },
    { id: 'b', title: 'Экспорт', status: 'skipped', result: 'Вне задачи' },
  ]
  state.payload.progress = progress
  await refresh()
  await expect(plan.getByText('Сессия 12345678')).toBeVisible()
  await expect(plan.getByText('Нет доступа')).toBeHidden()
  await btn(plan, 'Проверить данные').click()
  await expect(plan.getByText('Нет доступа')).toBeVisible()
  await expect(plan.getByRole('button', { name: /Открыть чат/ })).toHaveCount(0)
  await plan.getByText('Экспорт').click()
  await expect(plan.getByText('Вне задачи')).toBeVisible()
  state.failure = true
  await refresh()
  await expect(plan.getByRole('alert')).toBeVisible()
  await expect(plan.getByText('Нет доступа')).toBeVisible()
  state.failure = false
  progress.steps[0] = { id: 'a', title: 'Проверить данные', status: 'completed', result: 'Проверено' }
  await btn(plan, 'Обновить прогресс').click()
  await expect(plan.getByText('Все шаги учтены · план открыт')).toBeVisible()
  await expect(plan.getByText('Выполнено 1 из 2')).toBeVisible()
  await expect(plan.getByText('Пропущено · 1')).toBeVisible()
  progress.completedAt = '2026-12-17T00:00:00Z'
  progress.summary = 'Сравнение версий готово'
  await refresh()
  await expect(plan.getByText('План закрыт')).toBeVisible()
  await expect(plan.getByText(progress.summary)).toBeVisible()
  state.payload.progress = null
  await refresh()
  await expect(plan).toHaveCount(0)
})

test('progress fits a narrow dark drawer and closes it when navigating to a session', async ({ page }, testInfo) => {
  await page.setViewportSize({ width: 340, height: 825 })
  await page.emulateMedia({ colorScheme: 'dark' })
  const { state } = await progressFixture(page)
  state.payload.progress.steps[4].status = 'blocked'
  await page.goto('/?chat=tests&panel=area')
  const drawer = page.getByRole('dialog', { name: 'Рабочая область' })
  await expect(drawer.getByText('В работе · 2')).toBeVisible()
  await expect(drawer.getByText('Заблокировано', { exact: true })).toBeVisible()
  await expect(btn(drawer, 'Восстановить старую версию')).toHaveAttribute('aria-expanded', 'false')
  await page.evaluate(() => document.fonts.ready)
  await drawer.screenshot({ path: testInfo.outputPath('mobile.png') })
  state.payload.progress.steps[2].actor.chatTitle = 'LongTitle'.repeat(30)
  state.payload.progress.goal = 'LongGoal'.repeat(30)
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect(drawer.getByText(state.payload.progress.goal)).toBeVisible()
  expect(await drawer.locator('.workspace-body').evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true)
  await btn(drawer, 'Открыть чат «Проверка синхронизации»').click()
  await expect(drawer).toHaveCount(0)
})

test('promote a loose chat, attach a repository, start within the area and preserve standalone drafts', async ({ page }) => {
  const calls = await mock(page)
  await page.goto('/')
  const nav = page.getByRole('navigation')
  const input = page.getByRole('textbox', { name: 'Сообщение' })
  await input.fill('Не отправлять')
  await nav.getByText('Вопрос').click({ button: 'right' })
  await item(page, 'Создать рабочую область').click()
  await page.getByLabel('Название', { exact: true }).fill('Сборка')
  await btn(page, 'Создать').click()
  await btn(page, 'Добавить репозиторий').click()
  await page.getByRole('radio').check()
  await btn(page, 'Добавить').click()
  await expect(page.getByText('feat/design')).toBeVisible()
  expect(calls[0].body).toEqual({ title: 'Сборка', chatId: 'c' })
  expect(calls[1].body).toMatchObject({ appId: 'app', requestId: expect.any(String) })
  await expect(nav.getByText('Вопрос')).toHaveCount(1)
  await btn(nav, 'Сборка').hover()
  await btn(nav, 'Новый чат · Сборка').click()
  await expect(input).toHaveValue('')
  await input.fill('Ещё вопрос')
  await input.press('Enter')
  await expect(nav.getByText('Ещё вопрос')).toBeVisible()
  expect(calls[2].body).toMatchObject({ workspaceId: 'new', profileId: null })
  await btn(nav, 'Новый чат').click()
  await expect(input).toHaveValue('Не отправлять')
})

test('sidebar supports existing workspace links, decisions, pinning and completion controls', async ({ page }) => {
  const calls = await mock(page)
  await page.goto('/')
  const nav = page.getByRole('navigation')
  const folder = btn(nav, 'Редактор')
  await expect(folder).toHaveAttribute('aria-expanded', 'false')
  await expect(btn(nav, 'Новый чат · Редактор')).toHaveCount(0)
  await folder.click()
  await expect(nav.getByText('Активная сессия')).toBeVisible()
  await folder.click({ button: 'right' })
  await item(page, 'Открепить').click()
  await expect.poll(() => calls[0]?.body).toEqual({ pinned: false })
  await nav.getByText('Вопрос').click({ button: 'right' })
  await item(page, 'Добавить в область').click()
  await page.getByRole('combobox').click()
  await page.getByRole('option', { name: 'Редактор', exact: true }).click()
  await btn(page, 'Добавить').click()
  await expect(page.getByText('feat/design')).toBeVisible()
  expect(calls[1].body).toEqual({ chatId: 'c' })
  await folder.click({ button: 'right' })
  await item(page, 'Завершить').click()
  await expect(btn(page, 'Открыть заново')).toBeVisible()
  await btn(page, 'Открыть заново').click()
  await expect(page.getByRole('textbox', { name: 'Сообщение' })).toBeVisible()
})

test('completion shows progress until the linked workspace is confirmed', async ({ page }) => {
  const calls = await mock(page)
  const pending = Promise.withResolvers()
  await page.route('**/api/workspaces/w', async route => {
    if (route.request().method() === 'PATCH') await pending.promise
    await route.fallback()
  })
  await page.goto('/')
  const folder = btn(page.getByRole('navigation'), 'Редактор')
  await folder.click({ button: 'right' })
  await item(page, 'Завершить').click()
  await expect(page.getByText('Завершаем рабочую область…')).toBeVisible()
  await expect(folder).not.toHaveAccessibleDescription('Завершена')
  pending.resolve()
  await expect(page.getByText('Рабочая область завершена')).toBeVisible()
  await expect(folder).toHaveAccessibleDescription('Завершена')
  expect(calls.map(call => call.body)).toEqual([{ completed: true }])
})

for (const width of [390, 1440]) {
  test('recovers a pending completion across chats even when sidebar events lag at ' + width, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 })
    await mock(page)
    const area = { id: 'w', title: 'Редактор', coreId: 'core', completed: false, updatedAt: '2026-12-29T11:48:55.1Z', pendingWorkflow: 'complete' }
    const chats = ['a', 'b'].map(id => ({ ...target, id, title: 'Чат ' + id, status: 'idle', workspaceId: 'w' }))
    await page.addInitScript(({ area, chats }) => {
      const original = window.fetch
      window.fetch = async (path, init) => {
        if (path !== '/api/sidebar/events') return original(path, init)
        const body = new ReadableStream({
          start(controller) {
            let id = 0
            const emit = (event, data) => controller.enqueue(new TextEncoder().encode(
              'id: ' + ++id + '\nevent: ' + event + '\ndata: ' + JSON.stringify(data) + '\n\n'))
            emit('snapshot', { chats, workspaces: [area] })
            window.delayedUpdate = () => emit('patch', { workspaces: { updated: [area], removed: [] } })
          },
        })
        return new Response(body, { headers: { 'Content-Type': 'text/event-stream' } })
      }
    }, { area, chats })
    await page.route(/\/api\/chats\/[ab]$/, route => route.fulfill({ json: {
      chat: chats.find(chat => route.request().url().endsWith('/' + chat.id)), messages: [], queue: [],
    } }))
    const actions = []
    await page.route('**/api/workspaces/w', route => {
      if (route.request().method() !== 'PATCH') return route.fallback()
      const { completed } = route.request().postDataJSON()
      actions.push(completed)
      const updatedAt = completed ? '2026-12-29T11:48:55.11Z' : '2026-12-29T11:48:55.110000001Z'
      return route.fulfill({ json: { ok: true, workspace: { ...area, completed, pendingWorkflow: undefined, updatedAt } } })
    })
    await page.goto('/?chat=a')
    const input = page.getByRole('textbox', { name: 'Сообщение' })
    await btn(page, 'Проверить и повторить').click()
    await expect(btn(page, 'Открыть заново')).toBeVisible()
    await page.evaluate(() => window.delayedUpdate())
    if (width < 900) await btn(page, 'Открыть меню').click()
    await page.getByRole('navigation').getByText('Чат b').click()
    await expect(input).toHaveCount(0)
    await btn(page, 'Открыть заново').click()
    await expect(input).toBeVisible()
    expect(actions).toEqual([true, false])
  })
}

test('recovers a released build after a Core restart and shows progress across reloads', async ({ page }) => {
  await mock(page)
  const previous = { id: 'expired', phase: 'preparing', apps: ['app'], preparationReleased: true, coreInstance: 'old' }
  const detail = {
    workspace: { id: 'w', title: 'Редактор', coreId: 'core' }, environments: [], applications: {},
    detail: { worktrees: [{ id: 't', repository: 'acme/demo', branch: 'feat', pullRequests: [],
      apps: [{ appId: 'app', name: 'Movie Studio', installed: true }] }] },
    activations: [previous], activationPending: false,
  }
  const attempts = []
  await page.route('**/api/workspaces/w', route => route.fulfill({ json: detail }))
  await page.route('**/api/workspaces/w/activation/plan', route => route.fulfill({ json: {
    plan: { coreInstance: 'new', participants: [{ id: 'app', name: 'Movie Studio', kind: 'app', selected: true }] },
    planDigest: 'fresh', consequences: [],
  } }))
  await page.route('**/api/workspaces/w/activation/apply', route => {
    attempts.push(route.request().postDataJSON())
    detail.activationPending = true
    return route.abort('connectionreset')
  })
  await page.goto('/?chat=chat&panel=area')
  await btn(page, 'Продолжить переключение').click()
  await expect(page.getByText(/начнётся новая попытка/)).toBeVisible()
  expect(attempts).toEqual([])
  await btn(page, 'Переключить').click()
  await expect(btn(page, 'Идёт подготовка')).toBeDisabled()
  await page.reload()
  await expect(btn(page, 'Идёт подготовка')).toBeDisabled()
  expect(attempts).toEqual([{ requestId: expect.any(String), planDigest: 'fresh', selection: { coreSelected: false } }])
  expect(attempts[0].requestId).not.toBe('expired')
  detail.activationPending = false
  detail.activations.push({ id: attempts[0].requestId, phase: 'active', apps: ['app'] })
  await page.reload()
  await expect(page.getByText('Эта область', { exact: true })).toBeVisible()
  await expect(btn(page, 'Вернуть все обратно')).toBeEnabled()
  await expect(btn(page, 'Продолжить переключение')).toHaveCount(0)
})

test('switches all reviewed participants, accepts compatibility, controls test environments and confirms cleanup with stable id', async ({ page }) => {
  const calls = await mock(page)
  await page.goto('/?chat=chat&panel=area')
  await expect(page.getByText('Файлов с правками', { exact: false })).toBeVisible()
  await btn(page, 'Переключить компоненты').click()
  await expect(page.getByText('Тест переключения')).toBeVisible()
  await btn(page, 'Переключить').click()
  await btn(page, 'Вернуть все обратно').click()
  await expect(btn(page, 'Вернуть')).toBeDisabled()
  await page.getByRole('checkbox').check()
  await btn(page, 'Вернуть').click()
  await expect(btn(page, 'Переключить компоненты')).toBeVisible()
  expect(calls[1].body).toMatchObject({ selection: calls[0].body.selection, planDigest: 'digest' })
  expect(calls[2].body).toMatchObject({ activationId: 'act', return: { apps: ['app'], core: false, acceptDataChanges: true } })
  await btn(page, 'Остановить окружение').click()
  await expect(btn(page, 'Запустить окружение')).toBeVisible()
  await btn(page, 'Удалить окружение').click()
  expect(calls).toHaveLength(4)
  await btn(page, 'Удалить').click()
  await expect(btn(page, 'Удалить окружение')).toHaveCount(0)
  expect(calls[4].body.expectedRevision).toBe(2)
  await btn(page.getByRole('navigation'), 'Редактор').press('Delete')
  await expect(page.getByText('Demo → Release')).toBeVisible()
  expect(calls).toHaveLength(5)
  await btn(page, 'Остановить и удалить').click()
  await expect(page.getByText('С чего начнём?')).toBeVisible({ timeout: 8000 })
  expect(calls.slice(5).map(call => call.path)).toEqual(['chats/chat/stop', 'workspaces/w/delete', 'workspaces/w/delete'])
  expect(calls[6].body).toEqual(calls[7].body)
  expect(calls[6].body).toMatchObject({ confirmed: true, returnTargets: ['key'] })
})

for (const width of [390, 1440]) {
  test(`failed cleanup keeps the workspace and retries the same selection at ${width}px`, async ({ page }) => {
    await mock(page, { missingInCore: true })
    await page.route('**/api/workspaces/w/delete/details', route =>
      route.fulfill({ json: { returnTargets: [{ key: 'runtime', name: 'Demo', replacement: 'Release' }] } }))
    const attempts = []
    await page.route('**/api/workspaces/w/delete', route => {
      attempts.push(route.request().postDataJSON())
      return route.fulfill({ json: attempts.length === 1
        ? { ok: false, state: 'pending', error: 'Закройте программы, которые используют файлы.' }
        : { ok: true } })
    })
    await page.goto('/')
    await btn(page.getByRole('navigation'), 'Редактор').press('Delete')
    await page.setViewportSize({ width, height: 800 })
    const dialog = page.getByRole('dialog', { name: 'Удалить рабочую область?' })
    await btn(dialog, 'Удалить').click()
    await expect(dialog.getByRole('alert')).toContainText('Закройте программы')
    expect(await dialog.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true)
    await btn(dialog, 'Повторить удаление').click()
    await expect(dialog).toHaveCount(0)
    expect(attempts).toHaveLength(2)
    expect(attempts[1]).toEqual(attempts[0])
  })
}

test('a workspace deleted elsewhere can be removed from this Harness after explicit confirmation', async ({ page }) => {
  const calls = await mock(page, { missingInCore: true })
  await page.goto('/')
  const nav = page.getByRole('navigation')
  const folder = btn(nav, 'Редактор')
  await folder.click({ button: 'right' })
  await item(page, 'Удалить').click()
  const dialog = page.getByRole('dialog', { name: 'Удалить область из Harness?' })
  await expect(dialog).toContainText('Core не нашёл область «Редактор»')
  await expect(dialog).toContainText('Чаты и вложения (1)')
  await expect(dialog).toContainText('Активная сессия')
  await btn(dialog, 'Отмена').click()
  await expect(dialog).toHaveCount(0)
  expect(calls).toHaveLength(0)
  await folder.press('Delete')
  await btn(dialog, 'Удалить из Harness').click()
  await expect(nav.getByText('Вопрос')).toBeVisible()
  await expect(folder).toHaveCount(0)
  expect(calls).toEqual([{ path: 'workspaces/w/delete',
    body: { requestId: expect.any(String), confirmed: true, localOnly: true, returnTargets: [] } }])
})

test('a change of deletion scope requires a fresh confirmation', async ({ page }) => {
  const calls = await mock(page, { missingInCore: true })
  await page.route('**/api/workspaces/w/delete/details', route =>
    route.fulfill({ json: { returnTargets: [{ key: 'key', name: 'Demo', replacement: 'Release' }] } }), { times: 1 })
  await page.route('**/api/workspaces/w/delete', route =>
    route.fulfill({ status: 404, json: { error: 'Запись не найдена' } }), { times: 1 })
  await page.goto('/')
  const folder = btn(page.getByRole('navigation'), 'Редактор')
  await folder.press('Delete')
  await expect(page.getByText('Demo → Release')).toBeVisible()
  await btn(page, 'Удалить').click()
  await expect(btn(page, 'Удалить из Harness')).toBeVisible()
  await expect(page.getByText('Demo → Release')).toHaveCount(0)
  await btn(page, 'Отмена').click()
  await expect(folder).toBeVisible()
  expect(calls).toHaveLength(0)
})

test('sidebar chat titles use the available width and truncate only when needed', async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 900 })
  await mock(page)
  const chats = ['Поддержка DTS', 'Поддержка DTS и Dolby Digital'].map((title, i) =>
    ({ ...target, id: 'chat' + i, title, workspaceId: 'w', status: 'idle' }))
  await page.route('**/api/chats', route => route.fulfill({ json: { workspaces: [{ id: 'w', title: 'Редактор' }], chats } }))
  await page.goto('/?workspace=w')
  const titles = page.locator('.nav-chat-link .truncate')
  await expect(titles).toHaveText(chats.map(chat => chat.title))
  await page.evaluate(() => document.fonts.ready)
  const overflow = () => titles.evaluateAll(labels => labels.map(el => el.scrollWidth > el.clientWidth))
  const unusedWidth = () => titles.first().evaluate(label => {
    const row = label.parentElement
    return row.getBoundingClientRect().right - parseFloat(getComputedStyle(row).paddingRight) - label.getBoundingClientRect().right
  })
  await expect.poll(overflow).toEqual([false, false])
  expect(await unusedWidth()).toBeCloseTo(0, 0)

  const separator = page.getByRole('separator', { name: 'Ширина панели' })
  for (let i = 0; i < 7; i++) await separator.press('ArrowLeft')
  await expect(separator).toHaveAttribute('aria-valuenow', '222')
  await expect.poll(overflow).toEqual([false, true])
  await titles.first().hover()
  const action = page.getByTitle('Действия · Поддержка DTS', { exact: true })
  await expect(action).toHaveCSS('opacity', '1')
  const titleBox = await titles.first().boundingBox()
  expect(titleBox.x + titleBox.width).toBeLessThanOrEqual((await action.boundingBox()).x)
  expect(await unusedWidth()).toBeCloseTo(0, 0)
  expect(await overflow()).toEqual([false, true])
  await separator.press('Home')
  await expect.poll(overflow).toEqual([false, false])
})

test('Pull requests fits on one line at the default and minimum sidebar widths, with and without a count', async ({ page }) => {
  await page.setViewportSize({ width: 1600, height: 900 })
  await mock(page)
  await page.goto('/?screen=pulls')
  const entry = btn(page.getByRole('navigation'), 'Pull requests')
  const label = entry.getByText('Pull requests', { exact: true })
  const separator = page.getByRole('separator', { name: 'Ширина панели' })
  const fits = () => label.evaluate(el =>
    el.scrollWidth <= el.clientWidth && el.offsetHeight <= Math.ceil(parseFloat(getComputedStyle(el).lineHeight)))
  await expect(entry).toHaveText('Pull requests')
  await page.evaluate(() => document.fonts.ready)
  expect(await fits()).toBe(true)
  for (let i = 0; i < 7; i++) await separator.press('ArrowLeft')
  await expect(separator).toHaveAttribute('aria-valuenow', '222')
  expect(await fits()).toBe(true)
  await btn(page, 'Показать ещё').click()
  await expect(entry.getByText('3', { exact: true })).toBeVisible()
  expect(await fits()).toBe(true)
  await separator.press('Home')
  expect(await fits()).toBe(true)
})

test('pull requests filter, paginate and navigate to the linked workspace on mobile', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await mock(page)
  let historyRequests = 0
  await page.route('**/api/pulls/linked', route => { historyRequests++; return route.fallback() })
  await page.goto('/?screen=pulls')
  await expect(page.getByRole('link', { name: /Update UI/ })).toHaveAttribute('href', url)
  await expect(page.getByText('Old', { exact: false })).toHaveCount(0)
  await page.getByRole('combobox', { name: 'Состояние' }).click()
  await expect(page.getByRole('option', { name: 'Объединён' })).toBeDisabled()
  await page.keyboard.press('Escape')
  await page.getByLabel('Скрыть Dependabot').check()
  await expect(page.getByText('Bump React', { exact: false })).toHaveCount(0)
  await btn(page, 'Показать ещё').click()
  await expect(page.getByRole('link', { name: /More/ })).toBeVisible()
  expect(historyRequests).toBe(0)
  await page.getByRole('button', { name: /^Все / }).click()
  await page.getByLabel('Состояние').click()
  await page.getByRole('option', { name: 'Объединён', exact: true }).click()
  await expect(page.getByRole('link', { name: /Old/ })).toBeVisible()
  expect(historyRequests).toBe(1)
  await btn(page, 'Редактор').click()
  await expect(page.getByText('feat/design')).toBeVisible()
  await btn(page, 'Закрыть панель').click()
  await expect(page.getByRole('textbox', { name: 'Сообщение' })).toBeVisible()
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390)
})

test('keeps incidental Core deselected until explicitly chosen and excludes unavailable apps from the reviewed request', async ({ page }) => {
  const calls = await mock(page)
  let lastSelection
  await page.route('**/api/workspaces/w/activation/plan', route => {
    const { selection } = route.request().postDataJSON()
    lastSelection = selection
    return route.fulfill({ json: {
      plan: { participants: [
        { id: 'app', kind: 'app', selected: false, name: 'Demo', unavailable: 'Нет профиля разработки' },
        { id: 'hosty:core', worktreeId: 't', kind: 'core', name: 'Ядро', selected: selection.coreSelected },
      ] },
      planDigest: selection.coreSelected ? 'review-core' : 'no-core', consequences: [],
    } })
  })
  await page.goto('/?chat=chat&panel=area')
  await btn(page, 'Переключить компоненты').click()
  await expect(page.getByText('Нет профиля разработки')).toBeVisible()
  const core = page.getByRole('checkbox', { name: 'Hosty Core' })
  await expect(core).not.toBeChecked()
  await expect(btn(page, 'Переключить')).toBeDisabled()
  expect(lastSelection).toEqual({ coreSelected: false, apps: [{ appId: 'app', selected: false }] })
  await core.click()
  await expect(core).toBeChecked()
  await expect(btn(page, 'Переключить')).toBeEnabled()
  expect(lastSelection).toEqual({ coreSelected: true, apps: [{ appId: 'app', selected: false }] })
  await btn(page, 'Переключить').click()
  await expect.poll(() => calls.at(-1)?.body).toMatchObject({ selection: lastSelection, planDigest: 'review-core' })
})

test('Core can be the only component during creation, even when no apps are installed', async ({ page }) => {
  const calls = await mock(page)
  await page.route('**/api/workspace-apps', route => route.fulfill({ json: {
    apps: [], core: { available: true, sourceRevision: 'rev', sourceRef: 'v1' },
  } }))
  await page.route('**/api/workspaces/new', route => route.fulfill({ json: {
    workspace: { id: 'new', title: 'Ядро' }, activations: [], environments: [],
    detail: { worktrees: [{ id: 'core-tree', core: true, repository: 'acme/platform.git',
      branch: 'feat/core', apps: [], pullRequests: [] }] },
  } }))
  await page.goto('/')
  await btn(page, 'Варианты создания чата и области').click()
  await item(page, 'Новая рабочая область').click()
  await page.getByLabel('Название', { exact: true }).fill('Ядро')
  await page.getByRole('checkbox', { name: 'Hosty Core' }).check()
  await page.getByLabel(/Ветка ядра/).fill('main')
  await btn(page, 'Создать').click()
  await expect(page.locator('.workspace-app')).toHaveText(/Hosty Core/)
  expect(calls.map(call => call.path)).toEqual(['workspaces', 'workspaces/new/repositories'])
  expect(calls[1].body).toEqual({ requestId: expect.any(String),
    target: { kind: 'core', sourceRevision: 'rev' }, targetBranch: 'main' })
  await btn(page, 'Добавить репозиторий').click()
  await expect(page.getByText('Нет подходящих компонентов')).toBeVisible()
})

test('mobile component search keeps the current selections and does not create an area on Enter', async ({ page }, testInfo) => {
  const calls = await mock(page)
  const apps = Array.from({ length: 10 }, (_, n) => ({ id: 'dev.app' + n, name: 'Проект ' + (n + 1) }))
  await page.route('**/api/workspace-apps', route => route.fulfill({ json: {
    apps, core: { available: true, sourceRevision: 'rev', sourceRef: 'main' },
  } }))
  await page.goto('/')
  await btn(page, 'Варианты создания чата и области').click()
  await item(page, 'Новая рабочая область').click()
  await page.setViewportSize({ width: 340, height: 755 })
  const modal = page.getByRole('dialog', { name: 'Новая рабочая область' })
  await modal.getByLabel('Название', { exact: true }).fill('Сборка')
  await modal.getByText('Ядро платформы').click()
  const search = modal.getByRole('searchbox')
  await search.fill('app8')
  await search.press('Enter')
  await modal.getByRole('checkbox', { name: 'Проект 9' }).check()
  await search.clear()
  await expect(modal.getByRole('checkbox', { name: 'Hosty Core' })).toBeChecked()
  await expect(modal.getByText('Выбрано · 2')).toBeVisible()
  expect(await modal.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true)
  await modal.screenshot({ path: testInfo.outputPath('mobile-components.png') })
  await btn(page, 'Создать').click()
  await expect.poll(() => calls.map(c => c.path)).toEqual([
    'workspaces', 'workspaces/new/repositories', 'workspaces/new/repositories',
  ])
  expect(calls[1].body.target.kind).toBe('core')
  expect(calls[2].body.appId).toBe('dev.app8')
})

test('Core is offered in an existing workspace and does not masquerade as an app on retry', async ({ page }) => {
  const calls = await mock(page)
  await page.route('**/api/workspace-apps', route => route.fulfill({ json: {
    apps: [{ id: 'app', name: 'Demo' }], core: { available: true, sourceRevision: 'rev' },
  } }))
  await page.goto('/?chat=chat&panel=area')
  await btn(page, 'Добавить репозиторий').click()
  await page.getByRole('radio', { name: 'Hosty Core' }).check()
  await btn(page, 'Добавить').click()
  await expect.poll(() => calls.at(-1)).toEqual({ path: 'workspaces/w/repositories',
    body: { requestId: expect.any(String), target: { kind: 'core', sourceRevision: 'rev' } } })
  await page.route('**/api/workspaces/w', route => route.fulfill({ json: {
    workspace: { id: 'w', title: 'Редактор', pendingAppId: 'hosty:core' }, activations: [], environments: [],
  } }))
  await page.reload()
  await expect(page.getByText('Подключение Hosty Core не завершено.')).toBeVisible()
  await btn(page, 'Повторить подключение').click()
  await expect.poll(() => calls.at(-1)?.body).toEqual({ requestId: expect.any(String), target: { kind: 'core' } })
})

test('empty local workspaces can resume pending repository preparation after a reload', async ({ page }) => {
  const calls = await mock(page)
  await page.goto('/')
  await btn(page, 'Варианты создания чата и области').click()
  await item(page, 'Новая рабочая область').click()
  await page.getByLabel('Название', { exact: true }).fill('Подготовка')
  await btn(page, 'Создать').click()
  await expect(btn(page, 'Добавить репозиторий')).toBeEnabled()
  await page.route('**/api/workspaces/new', route => route.fulfill({ json: {
    workspace: { id: 'new', title: 'Подготовка', pendingAppId: 'app' },
    activations: [], environments: [], applications: {}, previewsUnavailable: true,
  } }))
  await page.reload()
  await expect(page.getByText('Сведения об окружениях недоступны')).toBeVisible()
  await expect(btn(page, 'Добавить репозиторий')).toBeDisabled()
  await btn(page, 'Повторить подключение').click()
  await expect.poll(() => calls.at(-1)).toMatchObject({ path: 'workspaces/new/repositories', body: { appId: 'app' } })
})

test('installing a stopped test environment lets the user explicitly start it', async ({ page }) => {
  const calls = await mock(page)
  await page.goto('/?chat=chat&panel=area')
  await btn(page, 'Установить окружение').click()
  await page.getByLabel('Название', { exact: true }).fill('Preview')
  await btn(page, 'Установить').click()
  await expect(btn(page, 'Preview')).toBeVisible()
  expect(calls).toHaveLength(1)
  expect(calls[0].body).toMatchObject({ label: 'Preview', requestId: expect.any(String) })
  await btn(page, 'Запустить окружение').click()
  await expect(btn(page, 'Остановить окружение')).toHaveCount(2)
  expect(calls[1]).toMatchObject({ path: 'workspaces/w/environments/preview/start', body: { expectedRevision: 1 } })
})

test('an environment request waits for explicit Core consent and keeps the original request id', async ({ page }) => {
  const calls = await mock(page)
  let first
  await page.route('**/api/workspaces/w/environments', route => {
    if (first) return route.fallback()
    first = route.request().postDataJSON()
    return route.fulfill({ json: { approvalUrl: 'https://core.example/review', digest: 'reviewed' } })
  })
  await page.goto('/?chat=chat&panel=area')
  await btn(page, 'Установить окружение').click()
  await page.getByLabel('Название', { exact: true }).fill('Preview')
  await btn(page, 'Установить').click()
  await expect(page.getByRole('link', { name: 'запрос в Core' })).toHaveAttribute('href', 'https://core.example/review')
  expect(calls).toHaveLength(0)
  await btn(page, 'Продолжить установку').click()
  await expect(btn(page, 'Preview')).toBeVisible()
  expect(calls[0].body).toEqual({ ...first, digest: 'reviewed' })
})

test('PR notifications reload the list and stop on navigation', async ({ page }) => {
  await mock(page)
  let watches = 0
  await page.route('**/api/pulls/events', route => {
    watches++
    return route.fulfill({ json: { changed: true } })
  })
  await page.goto('/?screen=pulls')
  await expect.poll(() => watches).toBeGreaterThanOrEqual(2)
  await btn(page, 'Вернуться в чат').click()
  await expect(page.getByText('С чего начнём?')).toBeVisible()
  const finalCount = watches
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect(page.getByRole('textbox', { name: 'Сообщение' })).toBeVisible()
  expect(watches).toBe(finalCount)
})
