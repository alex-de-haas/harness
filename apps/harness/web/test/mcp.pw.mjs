import { expect, test } from '@playwright/test'

const button = (page, name) => page.getByRole('button', { name, exact: true })
const identity = 'a'.repeat(64)
const tool = (name, hash, mode = 'disabled', isNew = false) => ({ name, group: 'Каталог', definition: hash.repeat(64), mode, isNew })
const library = {
  id: 'media.library', key: 'default', name: 'Медиатека', ready: true, identity,
  tools: [tool('list_movies', '1', 'run'), tool('edit_movie', '2', 'ask'), tool('upload_poster', '3', 'disabled', true), tool('delete_movie', '4')],
}
const core = {
  id: 'hosty:core', key: 'default', name: 'Core', ready: true, identity: 'b'.repeat(64),
  tools: [tool('list_apps', '5', 'disabled', true)],
}

for (const width of [390, 1440]) test(`MCP access through Core at ${width}px`, async ({ page }) => {
  await page.setViewportSize({ width, height: 850 })
  const data = {
    'auth/me': { active: true, userId: 'u1', appId: 'haas.harness', hostRole: 'host.admin' },
    chats: { chats: [] }, connections: { connections: [] }, profiles: { profiles: [] },
    mcp: { revision: 'r1', policy: { default: 'ask', targets: {} }, targets: [library, core, {
      id: 'harness:profiles', identity: 'c'.repeat(64), ready: true, key: 'default',
      name: 'Профили', tools: [tool('profile_list', '6'), tool('profile_create', '7'), tool('profile_edit', '8')],
    }] },
    'mcp/access/approval': { status: 'pending' },
  }
  const writes = []
  const approvalUrl = 'https://core.invalid/install/confirm/approval'
  await page.context().route(approvalUrl, route => route.fulfill({ contentType: 'text/html', body: 'Core' }))
  await page.route('**/api/**', route => {
    const request = route.request()
    const path = new URL(request.url()).pathname.slice(5)
    if (request.method() === 'GET') return route.fulfill({ json: data[path] ?? {} })
    if (path !== 'mcp/access' || request.method() !== 'POST') return route.abort()
    writes.push(request.postDataJSON())
    return route.fulfill({ json: { approvalUrl, id: 'approval' } })
  })

  await page.goto('/')
  if (width === 390) {
    await button(page, 'Открыть меню').click()
    const settings = button(page, 'Настройки')
    await expect(settings.getByTitle('Новые инструменты MCP · 2')).toBeVisible()
    await settings.click()
    await expect(button(page, 'Инструменты MCP').getByTitle('Новые инструменты MCP · 2')).toBeVisible()
    await button(page, 'Инструменты MCP').click()
  } else {
    await button(page, 'Посмотреть').click()
    await expect(page).toHaveURL(/section=mcp-new/)
  }
  const filters = page.getByRole('group', { name: 'Фильтр по доступу' })
  const access = name => page.getByRole('combobox', { name: 'Доступ · ' + name, exact: true })
  if (width === 390) await button(filters, 'Новые 2').click()
  await expect(button(filters, 'Новые 2')).toHaveAttribute('aria-pressed', 'true')
  await expect(access('list_movies')).toHaveCount(0)
  await expect(access('upload_poster')).toHaveText('Отключено')
  await page.getByLabel('Доступ для найденных инструментов').click()
  await page.getByRole('option', { name: 'Спрашивать', exact: true }).click()
  await access('list_apps').click()
  await page.getByRole('option', { name: 'Разрешить', exact: true }).click()
  await expect(button(filters, 'Разрешено 1')).toBeVisible()
  const region = page.getByRole('region', { name: 'Настройки' })
  const enable = page.getByRole('checkbox', { name: 'Разрешить управление профилями через MCP' })
  await expect(enable).not.toBeChecked()
  await enable.check()
  await expect(access('profile_create')).toHaveText('Спрашивать')
  await expect(access('profile_edit')).toHaveText('Спрашивать')
  await expect(button(region, 'Сохранить в Harness')).toBeVisible()
  expect(await region.evaluate(el => el.scrollWidth <= el.clientWidth && document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  const popup = page.context().waitForEvent('page')
  await button(region, 'Сохранить · 2').click()
  const review = await popup
  await expect(review).toHaveURL(approvalUrl)
  await expect(page.getByText('Ожидается подтверждение')).toBeVisible()
  expect(writes).toEqual([{ requestId: expect.any(String), changes: [
    { targetId: library.id, key: 'default', name: 'upload_poster', digest: '3'.repeat(64), mode: 'ask' },
    { targetId: core.id, key: 'default', name: 'list_apps', digest: '5'.repeat(64), mode: 'run' },
  ] }])
  await expect(access('list_apps')).toBeDisabled()
  await expect(button(filters, 'Разрешено 1')).toBeVisible()
  data['mcp/access/approval'].status = 'succeeded'
  data.mcp.targets = [library, core].map(source => ({
    ...source, tools: source.tools.map(item => item.isNew ?
      { ...item, isNew: false, mode: item.name === 'list_apps' ? 'run' : 'ask' } : item),
  }))
  await review.close()
  await page.evaluate(() => window.dispatchEvent(new Event('focus')))
  await expect(button(filters, 'Новые 0')).toBeVisible({ timeout: 8000 })
  await expect(button(filters, 'Разрешено 2')).toBeVisible()
  await expect(page.getByTitle('Новые инструменты MCP · 2')).toHaveCount(0)
})
