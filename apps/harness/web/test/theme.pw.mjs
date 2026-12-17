import { expect, test } from '@playwright/test'

const app = { appId: 'haas.harness', installationId: 'harness-1' }
const peer = { appId: 'hosty.shell', installationId: 'shell-1' }
const identity = { coreOrigin: 'https://core.test', userId: 'u1' }

test.beforeEach(async ({ page, baseURL }) => {
  const chat = { id: 'existing', title: 'Отчёт', status: 'idle' }
  const api = {
    'auth/me': { active: true, ...app, ...identity, hostRole: 'host.admin' },
    'ui/bootstrap': { version: 1, ...identity, app, peer: { ...peer, origins: [baseURL] } },
    chats: { chats: [chat], workspaces: [] },
    'chats/existing': { chat, messages: [], queue: [] },
    connections: { connections: [] }, profiles: { profiles: [] },
  }
  await page.route('**/api/**', route =>
    route.fulfill({ json: api[new URL(route.request().url()).pathname.slice(5)] ?? {} }))
})

async function assertTheme(frame, theme, preference) {
  const html = frame.locator('html')
  await expect(html).toHaveAttribute('data-hosty-theme', theme)
  await expect(html).toHaveAttribute('data-hosty-theme-preference', preference)
  await expect(html).toHaveCSS('color-scheme', theme)
  expect(await html.evaluate(root => root.classList.contains('dark'))).toBe(theme === 'dark')
}

test('standalone follows the OS until a manual choice and can return to system', async ({ page }) => {
  await page.emulateMedia({ colorScheme: 'dark' })
  await page.goto('/?hosty_theme=light&hosty_theme_preference=system&keep=1')
  await assertTheme(page, 'dark', 'system')
  await expect(page).toHaveURL(/\/\?keep=1$/)
  const choose = async name => {
    await page.getByRole('button', { name: /^Тема · / }).click()
    await page.getByRole('menuitemradio', { name }).click()
  }
  await choose('Светлая')
  await page.reload()
  await assertTheme(page, 'light', 'light')
  await choose('Тёмная')
  await page.emulateMedia({ colorScheme: 'light' })
  await assertTheme(page, 'dark', 'dark')
  await choose('Системная')
  await assertTheme(page, 'light', 'system')
  await page.emulateMedia({ colorScheme: 'dark' })
  await assertTheme(page, 'dark', 'system')
})

test('shell colour survives host and chat navigation, without reconnecting the surface', async ({ page }) => {
  await page.emulateMedia({ colorScheme: 'light' })
  await page.route('**/mock-shell', route => route.fulfill({ contentType: 'text/html', body: '<body></body>' }))
  await page.goto('/mock-shell')
  await page.evaluate(({ identity, peer }) => {
    const iframe = document.createElement('iframe')
    iframe.width = '1220'
    iframe.height = '650'
    window.events = []
    const offer = { version: 1, hostWindowId: crypto.randomUUID(), generation: crypto.randomUUID() }
    window.addEventListener('message', ({ data, source }) => {
      if (source !== iframe.contentWindow) return
      window.events.push(data)
      const send = payload => source.postMessage({ ...offer, childNonce: data.childNonce, ...payload }, location.origin)
      if (data.type === 'hosty:ui:probe') send({ type: 'hosty:ui:offer' })
      if (data.type === 'hosty:ui:accept')
        send({ type: 'hosty:ui:connected', ...identity, ...peer, capabilities: ['ui.composition.v1'] })
    })
    iframe.src = '/?hosty_theme=dark&hosty_theme_preference=system'
    document.body.append(iframe)
  }, { identity, peer })
  const frame = page.frameLocator('iframe')
  const events = type => page.evaluate(type => window.events.filter(e => e.type === type), type)
  await expect.poll(async () => (await events('hosty:ui:surface-state')).at(-1)?.route).toBe('/')
  await assertTheme(frame, 'dark', 'system')
  await expect(frame.getByRole('button', { name: /^Тема · / })).toHaveCount(0)
  await page.evaluate(() => document.querySelector('iframe').contentWindow.postMessage(
    { type: 'hosty:shell-theme', theme: 'light', preference: 'system' }, location.origin))
  await assertTheme(frame, 'light', 'system')
  await page.emulateMedia({ colorScheme: 'dark' })
  await frame.locator('html').evaluate(() => window.postMessage(
    { type: 'hosty:shell-theme', theme: 'dark', preference: 'dark' }, location.origin))
  await frame.getByText('Отчёт', { exact: true }).click()
  await expect.poll(async () => (await events('hosty:ui:surface-state')).at(-1)?.route).toBe('/?chat=existing')
  await assertTheme(frame, 'light', 'system')
  expect(await events('hosty:ui:accept')).toHaveLength(1)
  expect(await events('hosty:ui:auth-required')).toHaveLength(0)
})
