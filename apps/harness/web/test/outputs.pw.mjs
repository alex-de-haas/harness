import { expect, test } from '@playwright/test'

const chat = {
  id: '106b1792-522f-465b-8a7f-d675f055117c', model: 'one', connectionId: 'conn', profileId: null,
  effort: null, title: 'Постер для фильма', status: 'idle',
}
const job = 'a21b2ae2-591c-4c75-975c-0f71204a47b6'
const id = '609ae98b-cb47-4dcf-af6d-ab6029d1c013'
const historyUrl = '/api/chats/' + chat.id
const url = `${historyUrl}/outputs/${job}/${id}`
const ready = { id, kind: 'image', state: 'ready', url, mimeType: 'image/png', name: 'Постер.png' }
const output = data => ({ role: 'output', id: job + ':' + data.id, text: data.name ?? '', output: data })
const refresh = page => page.evaluate(() => window.dispatchEvent(new Event('online')))

async function setup(page, messages, file) {
  const replies = {
    '/api/auth/me': { active: true, userId: 'u', appId: 'haas.harness', hostRole: 'host.admin' },
    '/api/chats': { chats: [chat] },
    [historyUrl]: { chat, messages, queue: [] },
    '/api/connections': { connections: [] },
    '/api/profiles': { profiles: [] },
  }
  await page.route('**/api/**', route => {
    const path = new URL(route.request().url()).pathname
    return path === url ? file(route) : route.fulfill({ json: replies[path] })
  })
}

test('a live image stays between replies after delivery and reload', async ({ page }) => {
  const body = await page.screenshot({ clip: { x: 0, y: 0, width: 180, height: 120 } })
  const prompt = { role: 'user', text: 'Draw', id: job }
  const before = { role: 'assistant', text: 'Before', id: job + ':message:a' }
  const after = { role: 'assistant', text: 'After', id: job + ':message:b' }
  const placeholder = { ...output({ id, kind: 'image', state: 'generating' }), id: job + ':output:' + id }
  const frames = [before, placeholder, after].map((message, index) =>
    JSON.stringify({ job, sequence: String(index + 2), message }) + '\n').join('')
  let history = { chat: { ...chat, status: 'running' }, messages: [prompt], queue: [], live: { job, sequence: '1' } }
  await setup(page, [], route => route.fulfill({ contentType: 'application/octet-stream', body }))
  await page.route('**' + historyUrl, route => route.fulfill({ json: history }))
  await page.route('**' + historyUrl + '/live/' + job, route =>
    route.fulfill({ contentType: 'application/x-ndjson', body: frames }))
  await page.goto('/?chat=' + chat.id)
  const order = page.locator('.chat-body article .prose, .chat-body .aurora, .chat-body figure img')
  await expect(order).toHaveText(['Before', '', 'After'])
  await expect(page.locator('.aurora')).toBeVisible()
  history = { chat, messages: [prompt, before, { ...placeholder, output: ready }, after], queue: [] }
  await refresh(page)
  await expect(page.getByRole('img', { name: ready.name })).toBeVisible()
  await expect(order).toHaveText(['Before', '', 'After'])
  await page.reload()
  await expect(page.getByRole('img', { name: ready.name })).toBeVisible()
  await expect(order).toHaveText(['Before', '', 'After'])
})

test('one image per run output, from waiting to full screen, copy and download', async ({ page }) => {
  await page.setContent('<style>body{background:linear-gradient(45deg, steelblue, lightblue, palegreen)}</style>')
  const body = await page.screenshot({ clip: { x: 0, y: 0, width: 640, height: 480 } })
  const messages = [
    { role: 'user', text: 'Создай постер для фильма.', id: 'm1' },
    output({ id, kind: 'image', state: 'generating' }),
  ]
  let downloads = 0
  await setup(page, messages, route => {
    downloads++
    return route.fulfill({ contentType: 'application/octet-stream', body })
  })
  await page.addInitScript(() => {
    // Stub clipboard writes so the test never changes the user's clipboard.
    Object.defineProperty(navigator, 'clipboard', { value: {
      write: async ([item]) => { window.copied = (await item.getType('image/png')).size },
    } })
  })
  await page.goto('/?chat=' + chat.id)
  await expect(page.getByText('Создаю изображение…')).toBeVisible()
  expect(await page.locator('.aurora').evaluate(el => getComputedStyle(el, '::after').animationName)).toBe('drift')
  expect(downloads).toBe(0)
  messages[1] = output({ ...ready, sizeBytes: body.length })
  messages.push({ role: 'assistant', text: 'Постер готов.', id: 'm2' })
  await refresh(page)
  const preview = page.getByRole('button', { name: 'Увеличить изображение' })
  await expect(preview).toBeVisible()
  await expect(page.getByText('Создаю изображение…')).toHaveCount(0)
  await expect(page.getByText('Постер готов.')).toBeVisible()
  await preview.click()
  await expect(page.getByRole('dialog').getByRole('img')).toHaveAttribute('alt', ready.name)
  await page.keyboard.press('Escape')
  await preview.hover()
  await page.getByRole('button', { name: 'Скопировать изображение' }).click()
  await expect.poll(() => page.evaluate(() => window.copied)).toBe(body.length)
  const download = page.waitForEvent('download')
  await page.getByRole('link', { name: 'Скачать изображение' }).click()
  expect((await download).suggestedFilename()).toBe(ready.name)
  await refresh(page)
  await expect(page.getByRole('img')).toHaveCount(1)
  expect(downloads).toBe(1)
})

test('offscreen images wait for scrolling, keep the reader in place and release their blob', async ({ page }) => {
  const body = await page.screenshot({ clip: { x: 0, y: 0, width: 400, height: 100 } })
  const messages = [output(ready), ...Array.from({ length: 60 }, (_, i) =>
    ({ role: 'system', id: 'm' + i, text: 'Строка ' + i }))]
  let downloads = 0
  await setup(page, messages, route => {
    downloads++
    return route.fulfill({ contentType: 'application/octet-stream', body })
  })
  await page.goto('/?chat=' + chat.id)
  await expect(page.getByText('Строка 59')).toBeInViewport()
  expect(downloads).toBe(0)
  await page.getByRole('figure').scrollIntoViewIfNeeded()
  const image = page.getByRole('img', { name: ready.name })
  await expect(image).toBeInViewport()
  expect(downloads).toBe(1)
  const src = await image.getAttribute('src')
  messages[0] = output({ ...ready, state: 'expired' })
  await refresh(page)
  await expect(page.getByText('Файл больше недоступен')).toBeInViewport()
  await expect.poll(() => page.evaluate(url => fetch(url).then(() => true, () => false), src)).toBe(false)
})

test('audio is playable, undecodable video falls back to a safe download', async ({ page }) => {
  // 100 ms of silence, 8-bit mono PCM at 8 kHz.
  const body = Buffer.concat([
    Buffer.from('524946464403000057415645666d74201000000001000100401f0000401f0000010008006461746120030000', 'hex'),
    Buffer.alloc(800, 128),
  ])
  const messages = [output({ ...ready, kind: 'audio', name: 'Звук.wav', mimeType: 'audio/wav' })]
  await setup(page, messages, route => route.fulfill({ contentType: 'application/octet-stream',
    body: messages[0].output.kind === 'audio' ? body : 'not a video' }))
  await page.goto('/?chat=' + chat.id)
  const player = page.locator('audio[controls]')
  await expect(player).toBeVisible()
  await expect.poll(() => player.evaluate(audio => audio.duration)).toBeCloseTo(0.1)
  messages[0] = output({ ...ready, kind: 'video', name: 'Клип.webm', mimeType: 'video/webm' })
  await refresh(page)
  await expect(page.getByText('Предпросмотр недоступен. Можно скачать файл.')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Скачать файл' })).toBeVisible()
  await expect(player).toHaveCount(0)
})

test('a failed download retries in place, embedded access is checked on every transfer', async ({ page }) => {
  const messages = [output(ready)]
  let calls = 0
  await setup(page, messages, route => {
    expect(route.request().headers().authorization).toBe('Bearer iframe-only')
    return ++calls === 1
      ? route.fulfill({ status: 503, json: { error: 'Ошибка загрузки' } })
      : route.fulfill({ status: 403, headers: { 'x-harness-access': 'revoked' }, json: {} })
  })
  await page.route('**/embed', route => route.fulfill({ contentType: 'text/html',
    body: `<script>sessionStorage.setItem('harness:session', 'iframe-only')</script>
      <iframe src="/assistant?chat=${chat.id}" width="360" height="640"></iframe>` }))
  await page.goto('/embed')
  const assistant = page.frameLocator('iframe')
  await expect(assistant.getByText('Ошибка загрузки')).toBeVisible()
  await assistant.getByRole('button', { name: 'Повторить' }).click()
  await expect(assistant.getByRole('button', { name: 'Войти через Core' })).toBeVisible()
  expect(await page.evaluate(() => sessionStorage.getItem('harness:session'))).toBeNull()
})

test('legacy text stays readable, missing and cancelled files never start generation', async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 720 })
  await page.emulateMedia({ reducedMotion: 'reduce' })
  const messages = [
    { role: 'assistant', text: '**Готово** ![Описание](https://other.test/photo.png)', id: 'm1' },
    output({ ...ready, state: 'expired' }),
    output({ id: 'second', kind: 'video', state: 'cancelled' }),
    output({ id: 'third', kind: 'image', state: 'failed' }),
    output({ id: 'fourth', kind: 'image', state: 'saving' }),
  ]
  const requests = []
  await setup(page, messages, route => { requests.push(url); return route.abort() })
  await page.route('https://other.test/**', route => { requests.push('markdown'); return route.abort() })
  await page.goto('/assistant?chat=' + chat.id)
  await expect(page.getByText('Готово Описание')).toHaveCount(1)
  await expect(page.getByText('Файл больше недоступен')).toBeVisible()
  await expect(page.getByText('Генерация отменена')).toBeVisible()
  await expect(page.getByText('Не удалось создать изображение')).toBeVisible()
  await expect(page.getByText('Сохраняю изображение…')).toBeVisible()
  expect(await page.locator('.aurora').evaluate(el => getComputedStyle(el, '::after').animationName)).toBe('none')
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(360)
  expect(requests).toEqual([])
})

test('documents only download on demand and a refreshed history cannot expose a stale image', async ({ page }) => {
  let calls = 0
  const name = 'Справка.html'
  const messages = [output({ ...ready, kind: 'file', name, mimeType: 'text/html' })]
  await setup(page, messages, route => {
    calls++
    return route.fulfill({ contentType: 'text/html', body: '<b>Document</b>' })
  })
  await page.goto('/?chat=' + chat.id)
  await expect(page.getByText(name)).toBeVisible()
  expect(calls).toBe(0)
  const download = page.waitForEvent('download')
  await page.getByRole('button', { name: 'Скачать файл' }).click()
  expect((await download).suggestedFilename()).toBe(name)
  messages[0] = output({ ...ready, url: 'https://other.test/foreign.png' })
  await refresh(page)
  await expect(page.getByText('Некорректная ссылка на файл.')).toBeVisible()
  await expect(page.getByRole('img')).toHaveCount(0)
  expect(calls).toBe(1)
})
