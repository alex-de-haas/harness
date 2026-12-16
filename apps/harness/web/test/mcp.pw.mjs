import { expect, test } from '@playwright/test'

const button = (page, name) => page.getByRole('button', { name, exact: true })
const identity = 'a'.repeat(64)
const tool = (name, hash) => ({ name, group: 'Каталог', definition: hash.repeat(64) })
const library = {
  id: 'media.library', name: 'Медиатека', ready: true, offered: true, identity, denied: ['delete_movie'],
  tools: [tool('list_movies', '1'), tool('edit_movie', '2'), tool('upload_poster', '3'), tool('delete_movie', '4')],
}
const core = {
  id: 'hosty:core', name: 'Core', ready: true, offered: true, identity: 'b'.repeat(64), denied: [],
  tools: [{ ...tool('admin_only', '5'), blocked: 'Недоступно приложениям' }],
}

for (const width of [390, 1440]) test(`MCP rules without an agent provider at ${width}px`, async ({ page }) => {
  await page.setViewportSize({ width, height: 850 })
  const data = {
    'auth/me': { active: true, userId: 'u1', appId: 'haas.harness', hostRole: 'host.admin' },
    chats: { chats: [] }, connections: { connections: [] }, profiles: { profiles: [] },
    mcp: { revision: 'r1', directory: 'd1', policy: { default: 'ask', targets: {} }, targets: [library, core] },
  }
  const writes = []
  await page.route('**/api/**', route => {
    const request = route.request()
    const path = new URL(request.url()).pathname.slice(5)
    if (request.method() === 'GET') return route.fulfill({ json: data[path] ?? {} })
    if (path !== 'mcp' || request.method() !== 'PUT') return route.abort()
    writes.push(request.postDataJSON())
    return route.fulfill({ json: { revision: 'r2' } })
  })

  await page.goto('/')
  if (width === 390) await button(page, 'Открыть меню').click()
  await button(page, 'Настройки').click()
  await button(page, 'Инструменты MCP').click()
  const filters = page.getByRole('group', { name: 'Фильтр по доступу' })
  const access = name => page.getByRole('combobox', { name: 'Доступ · ' + name, exact: true })
  await button(filters, 'Спрашивать 3').click()
  await expect(access('list_movies')).toHaveValue('inherit')
  await expect(page.getByText('Доступность для')).toHaveCount(0)
  await expect(page.getByText('Использовать в Harness')).toHaveCount(0)
  await page.getByRole('combobox', { name: 'По умолчанию', exact: true }).selectOption('run')
  await button(filters, 'Разрешено 3').click()
  await access('edit_movie').selectOption('ask')
  await access('upload_poster').selectOption('disabled')
  await expect(button(filters, 'Разрешено 1')).toBeVisible()
  await expect(button(filters, 'Спрашивать 1')).toBeVisible()
  await button(filters, 'Отключено 1').click()
  await expect(access('upload_poster')).toHaveValue('disabled')
  await expect(page.getByText('admin_only')).toHaveCount(0)
  await button(filters, 'Недоступно 2').click()
  await expect(page.getByText('delete_movie')).toBeVisible()
  await expect(page.getByText('Недоступно приложениям')).toBeVisible()
  await expect(access('admin_only')).toHaveCount(0)
  await expect(access('upload_poster')).toHaveCount(0)
  const settings = page.getByRole('region', { name: 'Настройки' })
  expect(await settings.evaluate(el => el.scrollWidth <= el.clientWidth && document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  await button(settings, 'Сохранить').click()
  await expect.poll(() => writes).toEqual([{ revision: 'r1', policy: { default: 'run', targets: {
    [library.id]: expect.objectContaining({ identity, rules: {
      edit_movie: { mode: 'ask', definition: library.tools[1].definition },
      upload_poster: { mode: 'disabled', definition: library.tools[2].definition },
    } }),
  } } }])
})
