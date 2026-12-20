import { expect, test } from '@playwright/test'

for (const width of [390, 1440]) {
  test('sidebar streams folder indicators and clears a decision without polling at ' + width, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 })
    const requests = []
    const data = {
      'auth/me': { active: true, userId: 'u1', appId: 'haas.harness', hostRole: 'host.admin' },
      profiles: { profiles: [] }, connections: { connections: [] },
    }
    await page.route('**/api/**', route => {
      const path = new URL(route.request().url()).pathname.slice(5)
      requests.push(path)
      return route.fulfill({ json: data[path] ?? {} })
    })
    await page.addInitScript(() => {
      const fetch = window.fetch
      window.streams = 0
      window.fetch = async (path, init) => {
        if (path !== '/api/sidebar/events') return fetch(path, init)
        window.streams++
        const body = new ReadableStream({
          start(controller) {
            let id = 0
            const emit = (event, data) => controller.enqueue(new TextEncoder().encode(
              'id: ' + ++id + '\nevent: ' + event + '\ndata: ' + JSON.stringify(data) + '\n\n'))
            const chat = { id: 'c', workspaceId: 'w', title: 'Проверка', status: 'running', pendingCount: 1 }
            const area = { id: 'w', pinned: true, title: 'Авторизация с очень длинным названием', summary: {
              progress: { completed: 10, skipped: 0, total: 20 }, codeStatus: 'draft', open: 1, drafts: 1, merged: 3, closed: 0,
            } }
            emit('snapshot', { chats: [chat], workspaces: [area, { id: 'empty', title: 'Идеи' }] })
            window.finishWork = () => {
              emit('patch', { chats: { updated: [{ ...chat, pendingCount: 0 }], removed: [] } })
              area.summary = { ...area.summary, codeStatus: 'merged',
                progress: { completed: 20, skipped: 0, total: 20 }, open: 0, drafts: 0, merged: 4 }
              window.setCompleted(false)
            }
            window.setCompleted = completed => emit('patch', { workspaces: { updated: [{ ...area, completed }], removed: [] } })
          },
        })
        return new Response(body, { headers: { 'Content-Type': 'text/event-stream' } })
      }
    })
    await page.goto('/')
    if (width < 900) await page.getByRole('button', { name: 'Открыть меню' }).click()
    const folder = page.getByRole('button', { name: 'Авторизация с очень длинным названием', exact: true })
    await expect(folder.locator('.nav-indicators')).toHaveText('10/20')
    await expect(folder).toHaveAccessibleDescription(/Черновик PR.*Влито PR — 3/)
    await expect(folder.locator('.lucide-git-pull-request-draft')).toBeVisible()
    await expect(page.locator('.nav-pending')).toBeVisible()
    await expect(page.locator('.nav-activity')).toHaveCount(0)
    await expect(page.locator('.nav-indicators')).toHaveCount(1)
    expect(await folder.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true)
    const heights = await page.locator('.nav-folder-link').evaluateAll(rows => rows.map(row => row.clientHeight))
    expect(heights[0]).toBe(heights[1])
    await page.evaluate(() => window.finishWork())
    await expect(page.locator('.nav-pending')).toHaveCount(0, { timeout: 1500 })
    await expect(page.locator('.nav-activity')).toBeVisible()
    await expect(folder.locator('.nav-indicators')).toHaveText('20/20')
    await expect(folder.locator('.lucide-git-merge')).toBeVisible()
    await page.evaluate(() => window.setCompleted(true))
    await expect(folder).toHaveAccessibleDescription('Завершена')
    await expect(folder.locator('.nav-indicators')).toHaveCount(0)
    await page.evaluate(() => window.setCompleted(false))
    await expect(folder.locator('.nav-indicators')).toHaveText('20/20')
    await expect(folder.locator('.lucide-git-merge')).toBeVisible()
    await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')))
    if (width > 900) await page.waitForTimeout(6500)
    expect(requests.filter(path => ['chats', 'sidebar'].includes(path))).toEqual([])
    expect(await page.evaluate(() => window.streams)).toBe(1)
  })
}
