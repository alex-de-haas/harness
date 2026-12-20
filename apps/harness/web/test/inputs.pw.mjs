import { expect, test } from '@playwright/test'

const target = { model: 'one', effort: null, connectionId: 'conn', profileId: null }
const button = (page, name) => page.getByRole('button', { name, exact: true })
const editor = page => page.getByRole('textbox', { name: 'Сообщение' })

async function fixture(page) {
  const submitted = []
  const recordings = []
  const files = []
  const prompts = [{ name: 'Ревью', text: 'Проведи ревью' }, { name: 'Merge', text: 'Проверь CI' }]
  const voice = { 'speech-to-text': { options: [{ id: 'mic', name: 'Codex · Personal', available: true }], chosen: null },
    'text-to-speech': { options: [], chosen: null } }
  const chat = { ...target, id: 'c1', title: 'Отчёт', status: 'running' }
  const data = {
    'auth/me': { active: true, userId: 'u1', appId: 'haas.harness', hostRole: 'host.admin' },
    chats: { chats: [chat] }, 'chats/c1': { chat, messages: [], queue: [] },
    connections: { connections: [{ id: 'conn', provider: 'Agent', name: 'Основной', ready: true, models: [{ id: 'one', efforts: [] }] }] },
    profiles: { profiles: [] }, settings: { maxRuns: 4, instructions: '' }, areas: { areas: [] }, pulls: { pulls: [] },
    'inputs/apps': { apps: [{ id: 'demo.app', displayName: 'Демо' }] }, 'inputs/prompts': { prompts },
    'inputs/voice': voice, 'inputs/transcribe': { binding: 'mic' },
  }
  await page.route('**/api/**', route => {
    const req = route.request()
    const url = new URL(req.url())
    const path = url.pathname.slice(5)
    if (req.method() === 'GET') return route.fulfill({ json: data[path] || {} })
    expect(req.headers()['x-harness-request']).toBe('1')
    if (path === 'inputs/files') {
      files.push(req.postDataBuffer())
      return route.fulfill({ json: { id: 'file-' + files.length, name: url.searchParams.get('name'), sizeBytes: req.postDataBuffer().length } })
    }
    if (path === 'inputs/transcribe') {
      expect(url.searchParams.get('binding')).toBe('mic')
      recordings.push(req.postDataBuffer())
      return route.fulfill({ json: { text: 'Проверить сборку' } })
    }
    if (path === 'inputs/prompts') data[path] = req.postDataJSON()
    if (path === 'inputs/voice') voice['speech-to-text'].chosen = req.postDataJSON()['speech-to-text']
    if (path === 'chats/c1/messages') submitted.push(req.postDataJSON())
    return route.fulfill({ json: { ok: true } })
  })
  await page.goto('/?chat=c1')
  await expect(editor(page)).toBeVisible()
  return { submitted, recordings, files, data }
}

test('direct picks, shortcuts and pasted screenshots are staged before a single send', async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 740 })
  const { submitted, files } = await fixture(page)
  const field = editor(page)
  await button(page, 'Добавить').click()
  await page.getByRole('button', { name: /Приложение/ }).click()
  await page.getByRole('option', { name: /Демо/ }).click()
  await expect(field).toHaveValue('@demo.app ')
  await field.pressSequentially('!mer')
  await expect(page.getByRole('option', { name: /Merge/ })).toBeVisible()
  await field.press('Enter')
  await expect(field).toHaveValue('@demo.app Проверь CI')
  await field.evaluate(input => {
    const data = new DataTransfer()
    data.items.add(new File(['image'], 'shot.png', { type: 'image/png' }))
    input.dispatchEvent(new ClipboardEvent('paste', { bubbles: true, clipboardData: data }))
  })
  await expect(button(page, 'Убрать shot.png')).toBeEnabled()
  await page.locator('input[type=file]').setInputFiles({ name: 'test.txt', mimeType: 'text/plain', buffer: Buffer.from('file') })
  await expect(button(page, 'Убрать test.txt')).toBeEnabled()
  await page.reload()
  await expect(button(page, 'Убрать shot.png')).toBeEnabled()
  expect(submitted).toHaveLength(0)
  expect(files.map(f => f.toString())).toEqual(['image', 'file'])
  await field.press('Enter')
  await expect.poll(() => submitted).toEqual([expect.objectContaining({
    text: '@demo.app Проверь CI', fileIds: ['file-1', 'file-2'], appIds: ['demo.app'],
  })])
  await expect(field).toHaveValue('')
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(360)
})

test('the app picker and draft show Core icons and fall back for missing icons', async ({ page }) => {
  const { data } = await fixture(page)
  const origin = 'https://core.test'
  const icon = '/api/apps/demo.app/assets/icon.svg'
  data.appearance = { origin, apps: { 'demo.app': { icon }, 'other.app': {} } }
  data['inputs/apps'].apps.push({ id: 'other.app', displayName: 'Другое' })
  await page.route(origin + icon, route => route.fulfill({
    contentType: 'image/svg+xml',
    body: '<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32"/></svg>',
  }))
  await page.reload()
  await editor(page).fill('@')
  const demo = page.getByRole('option', { name: /Демо/ })
  await expect(demo.locator('img')).toHaveAttribute('src', origin + icon)
  await expect(demo.locator('img')).toHaveJSProperty('naturalWidth', 32)
  await expect(page.getByRole('option', { name: /Другое/ }).locator('svg')).toBeVisible()
  await demo.click()
  await expect(page.locator('.draft-item img')).toHaveAttribute('src', origin + icon)
  await expect(page.locator('.draft-item img')).toHaveJSProperty('naturalWidth', 32)
})

test('removed references are not sent, inline @ is available without the menu', async ({ page }) => {
  const { submitted } = await fixture(page)
  const field = editor(page)
  await field.fill('Проверь @dem')
  await expect(page.getByRole('option', { name: /Демо/ })).toBeVisible()
  await field.press('Tab')
  await expect(field).toHaveValue('Проверь @demo.app ')
  await field.fill('Без приложения')
  await field.press('Enter')
  await expect.poll(() => submitted.length).toBe(1)
  expect(submitted[0]).not.toHaveProperty('appIds')
})

test('Markdown preserves a picked app but typing the same text never attaches it', async ({ page }) => {
  const { submitted } = await fixture(page)
  const field = editor(page)
  const text = '**@demo.app** Проверь календарь'
  await field.fill('@dem')
  await page.getByRole('option', { name: /demo\.app/ }).click()
  await expect(field).toHaveValue('@demo.app ')
  await field.fill(text)
  await field.press('Enter')
  await expect(field).toHaveValue('')
  expect(submitted[0]).toMatchObject({ text, appIds: ['demo.app'] })
  await field.fill('@dem')
  await page.getByRole('option', { name: /demo\.app/ }).click()
  await field.clear()
  await field.fill(text)
  await field.press('Enter')
  await expect.poll(() => submitted.length).toBe(2)
  expect(submitted[1].text).toBe(text)
  expect(submitted[1]).not.toHaveProperty('appIds')
})

test('sent prompts separate leading context from inline mentions and code on mobile', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 720 })
  const { data } = await fixture(page)
  data.appearance = { origin: page.url(), apps: { 'demo.app': { name: 'Демо' }, 'other.app': { name: 'Другое' } } }
  data['chats/c1'].authors = { job: { connectionId: 'conn' } }
  data['chats/c1'].messages = [{
    id: 'job', role: 'user', appIds: ['demo.app'], text: '@demo.app Проверь **календарь** в other.app и `demo.app`',
  }]
  await page.reload()
  const card = page.locator('.user-message')
  const attached = card.locator('.app-mention[data-attached="true"]')
  await expect(attached).toHaveText('Демо')
  await expect(attached).toHaveAttribute('title', /demo\.app/)
  await expect(card.locator('p .app-mention[data-attached="false"]')).toHaveText('Другое')
  await expect(card.locator('strong')).toHaveText('календарь')
  await expect(card.locator('code')).toHaveText('demo.app')
  const box = await attached.boundingBox()
  expect(box.y + box.height).toBeLessThanOrEqual((await card.locator('p').boundingBox()).y)
  expect(await card.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true)
})

test('Mermaid renders locally in prompts and replies, switches theme and zooms within the chat', async ({ page }) => {
  const { data } = await fixture(page)
  const flow = 'flowchart LR\nA[Начало] --> B[Конец]'
  const sequence = 'sequenceDiagram\nAlice->>Bob: Hello'
  data['chats/c1'].messages = [
    { id: 'flow', role: 'user', text: '```Mermaid\n' + flow + '\n```' },
    { id: 'sequence', role: 'assistant', text: '~~~mermaid\n' + sequence + '\n~~~' },
  ]
  await page.emulateMedia({ colorScheme: 'light' })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.route('**/*.woff2', route => route.abort())
  await page.reload()
  const prompt = page.locator('#message-flow figure')
  const reply = page.locator('#message-sequence figure')
  const diagram = reply.getByRole('img')
  for (const [figure, label] of [[prompt, 'Начало'], [reply, 'Hello']]) {
    const img = figure.getByRole('img')
    await expect(img).toHaveAttribute('src', /^data:image\/svg\+xml/)
    await img.evaluate(node => node.decode())
    expect(decodeURIComponent(await img.getAttribute('src'))).toContain(label)
  }
  const light = await diagram.getAttribute('src')
  await page.emulateMedia({ colorScheme: 'dark' })
  await expect.poll(() => diagram.getAttribute('src')).not.toBe(light)
  // Leave room for a non-overlay scrollbar in a 320px panel with fallback fonts.
  await page.setViewportSize({ width: 304, height: 740 })
  const reset = button(prompt, '100%')
  const source = button(prompt, 'Код')
  await expect.poll(async () => Math.abs((await source.boundingBox()).y - (await reset.boundingBox()).y)).toBeLessThan(1)
  const width = (await diagram.boundingBox()).width
  await button(reply, 'Увеличить').press('Enter')
  await expect(button(reply, '125%')).toBeVisible()
  expect((await diagram.boundingBox()).width).toBeGreaterThan(width)
  await expect(button(prompt, '100%')).toBeVisible()
  await button(reply, '125%').click()
  expect((await diagram.boundingBox()).width).toBeCloseTo(width)
  await button(reply, 'Код').click()
  await expect(reply.locator('code')).toHaveText(sequence)
  await button(reply, 'Диаграмма').click()
  await expect(diagram).toBeVisible()
  expect(await page.locator('.chat-body').evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true)
})

test('bad Mermaid falls back to text and a folded diagram stays inert until expanded', async ({ page }) => {
  const { data } = await fixture(page)
  const bad = 'invalid <img src="https://external.test/image">'
  data['chats/c1'].messages = [
    { id: 'bad', role: 'assistant', text: '```mermaid\n' + bad + '\n```\n\n```js\nhello\n```' },
    { id: 'fold', role: 'user', text: '1\n2\n3\n4\n5\n\n```mermaid\ngraph TD\nA --> B\n```' },
  ]
  await page.reload()
  const invalid = page.locator('#message-bad')
  await expect(invalid.getByRole('status')).toContainText('Не удалось построить')
  await expect(invalid.locator('figure code')).toHaveText(bad)
  await expect(invalid.locator('figure img')).toHaveCount(0)
  await expect(invalid.locator('pre code.language-js')).toHaveText('hello')
  const folded = page.locator('#message-fold')
  await expect(folded.locator('figure')).toHaveJSProperty('inert', true)
  await button(folded, 'Показать полностью').click()
  await expect(folded.locator('figure')).toHaveJSProperty('inert', false)
  await expect(folded.locator('figure img')).toBeVisible()
})

test('sent prompts fold independently after five rendered lines and keep attachments accessible', async ({ page }) => {
  const { data } = await fixture(page)
  const five = 'Один\nДва\nТри\nЧетыре\nПять'
  data['chats/c1'].messages = [
    { id: 'five', role: 'user', text: five },
    { id: 'six', role: 'user', text: five + '\n[**Шесть**](https://example.org)', files: [{ id: 'f', name: 'input.txt' }] },
    { id: 'reply', role: 'assistant', text: five + '\nОтвет' },
    { id: 'code', role: 'user', text: '```\n' + five + '\nШесть\n```' },
  ]
  await page.reload()
  const more = 'Показать полностью'
  await expect(button(page, more)).toHaveCount(2)
  await expect(button(page, 'input.txt')).toBeVisible()
  const prompt = page.locator('#message-six')
  const last = prompt.locator('strong')
  const toggle = button(prompt, more)
  await prompt.scrollIntoViewIfNeeded()
  await expect(toggle).toHaveAttribute('aria-expanded', 'false')
  await expect(last).not.toBeInViewport()
  await toggle.press('Shift+Tab')
  await expect(button(prompt, 'Обсудить сообщение')).toBeFocused()
  await toggle.press('Enter')
  await expect(last).toBeInViewport()
  await expect(button(page.locator('#message-code'), more)).toBeVisible()
  await expect(button(prompt, 'Свернуть')).toHaveAttribute('aria-expanded', 'true')
  await button(prompt, 'Свернуть').press('Shift+Tab')
  await expect(prompt.getByRole('link', { name: 'Шесть' })).toBeFocused()
  await button(prompt, 'Свернуть').press('Space')
  await expect(last).not.toBeInViewport()
  await expect(toggle).toBeFocused()
})

test('a dictated paragraph follows the chat width and opens without scrolling to its end', async ({ page }) => {
  const { data } = await fixture(page)
  const phrase = 'Проверить сборку и посмотреть последние сообщения. '
  data['chats/c1'].messages = [
    { id: 'wrapped', role: 'user', text: phrase.repeat(5) },
    { id: 'long', role: 'user', text: phrase.repeat(60) },
  ]
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.reload()
  const wrapped = page.locator('#message-wrapped')
  const more = 'Показать полностью'
  await expect(wrapped.locator('p')).toBeVisible()
  await expect(button(wrapped, more)).toHaveCount(0)
  await page.setViewportSize({ width: 360, height: 740 })
  await expect(button(wrapped, more)).toBeVisible()
  await page.setViewportSize({ width: 1440, height: 900 })
  await expect(button(wrapped, more)).toHaveCount(0)

  const long = page.locator('#message-long')
  const visibleLines = () => long.locator('button[aria-controls]').evaluate(toggle => {
    const clip = document.getElementById(toggle.getAttribute('aria-controls'))
    return clip.clientHeight / parseFloat(getComputedStyle(clip).lineHeight)
  })
  expect(await visibleLines()).toBe(5)
  await button(long, more).click()
  await expect(button(long, 'Свернуть')).toBeAttached()
  expect(await visibleLines()).toBeGreaterThan(5)
  await expect(wrapped).toBeInViewport()
  await button(long, 'Свернуть').click()
  await expect(button(long, more)).toBeInViewport()
  expect(await visibleLines()).toBe(5)
})

test('settings save presets and speech connection independently', async ({ page }) => {
  const { data } = await fixture(page)
  await button(page, 'Настройки').click()
  await button(page, 'Промпты').click()
  await expect(page.getByText('!Ревью', { exact: true })).toBeVisible()
  await expect(page.locator('.pref-card').getByRole('textbox')).toHaveCount(0)
  await button(page, 'Добавить промпт').click()
  await page.getByLabel('Название промпта').fill('Статус')
  await page.getByLabel('Текст промпта').fill('Проверь статус')
  await button(page, 'Сохранить').click()
  await expect.poll(() => data['inputs/prompts'].prompts.at(-1)).toEqual({ name: 'Статус', text: 'Проверь статус' })
  await expect(button(page, 'Редактировать !Статус')).toBeVisible()
  await button(page, 'Настройки').click()
  await button(page, 'Голос').click()
  const dictation = page.getByRole('combobox', { name: 'Диктовка' })
  await expect(dictation).toHaveText('Не выбрано')
  await dictation.click()
  await page.getByRole('option', { name: 'Codex · Personal', exact: true }).click()
  await button(page, 'Сохранить').click()
  await expect.poll(() => data['inputs/voice']['speech-to-text'].chosen).toBe('mic')
  await expect(dictation).toHaveText('Codex · Personal')
  await dictation.click()
  await page.getByRole('option', { name: 'Не выбрано' }).click()
  await button(page, 'Сохранить').click()
  await expect.poll(() => data['inputs/voice']['speech-to-text'].chosen).toBeNull()
})

test('prompt rows open a single draft and preserve the original list on cancel or failed save', async ({ page }) => {
  const { data } = await fixture(page)
  const original = [{ name: '!pr', text: 'Собери PR' }, { name: 'Ревью', text: 'Проверь код' }]
  data['inputs/prompts'].prompts = original
  await page.goto('/?screen=profiles&section=prompts')
  await expect(page.getByText('!pr', { exact: true })).toBeVisible()
  await page.getByText('Собери PR').click()
  const name = page.getByLabel('Название промпта')
  const text = page.getByLabel('Текст промпта')
  const save = button(page, 'Сохранить')
  await expect(name).toHaveValue('!pr')
  await expect(save).toBeDisabled()
  await name.fill('  !ревью ')
  await expect(page.getByText('Промпт с таким названием уже есть.')).toBeVisible()
  await expect(save).toBeDisabled()
  await name.fill('Новый')
  await text.fill('  ')
  await expect(save).toBeDisabled()
  await text.press('Escape')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(button(page, 'Редактировать !pr')).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(name).toHaveValue('!pr')
  await expect(text).toHaveValue('Собери PR')
  const updated = 'Проверь CI.\nЗатем подготовь PR.'
  await text.fill(updated)
  await page.route('**/api/inputs/prompts', route => route.fulfill({ status: 500, json: { error: 'Ошибка сохранения' } }), { times: 1 })
  await save.click()
  await expect(page.getByText('Ошибка сохранения')).toBeVisible()
  await expect(text).toHaveValue(updated)
  expect(data['inputs/prompts'].prompts).toEqual(original)
  await save.click()
  await expect(button(page, 'Редактировать !pr')).toContainText('Проверь CI.')
  expect(data['inputs/prompts'].prompts).toEqual([{ name: '!pr', text: updated }, original[1]])
})

test('long prompt rows fit narrow screens and require confirmation before deleting', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 720 })
  const { data } = await fixture(page)
  const name = 'Я'.repeat(80)
  data['inputs/prompts'].prompts = [{ name, text: 'А'.repeat(16000) }]
  await page.goto('/?screen=profiles&section=prompts')
  const card = page.locator('.pref-card')
  const remove = button(page, 'Удалить !' + name)
  await expect(remove).toBeVisible()
  expect(await card.evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true)
  await remove.click()
  await expect(page.getByRole('dialog')).toContainText('!' + name)
  await button(page, 'Отмена').click()
  expect(data['inputs/prompts'].prompts).toHaveLength(1)
  await remove.click()
  await button(page, 'Удалить').click()
  await expect(page.getByText('Пока нет промптов')).toBeVisible()
  expect(data['inputs/prompts'].prompts).toEqual([])
  await expect(button(page, 'Добавить промпт')).toBeFocused()
})

async function startDictation(page) {
  await page.evaluate(() => {
    // Use a generated sine wave to exercise the real AudioWorklet. Never open a device.
    navigator.mediaDevices.getUserMedia = async () => {
      const audio = new AudioContext()
      const osc = audio.createOscillator()
      const output = audio.createMediaStreamDestination()
      osc.connect(output)
      osc.start()
      window.fixtureAudio = { stream: output.stream, audio }
      return output.stream
    }
  })
  await button(page, 'Диктовка').click()
  await expect(button(page, 'Завершить диктовку')).toBeVisible()
  await expect.poll(() => page.locator('[aria-label="Идёт запись"] span').evaluateAll(nodes =>
    nodes.some(n => parseFloat(n.style.height) > 3))).toBe(true)
}

test('inline dictation stops the microphone and transcribes PCM16 only into the draft', async ({ page }) => {
  const { submitted, recordings } = await fixture(page)
  await startDictation(page)
  await button(page, 'Завершить диктовку').click()
  await expect(editor(page)).toHaveValue('Проверить сборку')
  expect(recordings[0].toString('ascii', 0, 4)).toBe('RIFF')
  expect(recordings[0].readUInt32LE(24)).toBe(16000)
  expect(recordings[0].readUInt32LE(40)).toBe(recordings[0].length - 44)
  expect(await page.evaluate(() => window.fixtureAudio.stream.getTracks()[0].readyState)).toBe('ended')
  expect(submitted).toHaveLength(0)
  await page.evaluate(() => window.fixtureAudio.audio.close())
})

async function analysisFixture(page) {
  const { data, recordings, submitted } = await fixture(page)
  data.profiles.profiles.push({ ...target, id: 'review', name: 'Аналитик' })
  data['chats/c1/diagnostics'] = { title: 'Отчёт', turns: [{ id: 'turn', input: 5, output: 7, calls: [] }] }
  await page.goto('/?chat=c1&screen=diagnostics')
  await button(page, 'Анализ профилем').click()
  await page.getByRole('combobox', { name: 'Профиль' }).click()
  await page.getByRole('option', { name: 'Аналитик' }).click()
  const task = page.getByRole('textbox', { name: 'Задание' })
  return { task, recordings, submitted }
}

test('diagnostic dictation appends to the suggested task and closing stops further capture', async ({ page }) => {
  const { task, recordings } = await analysisFixture(page)
  const initial = await task.inputValue()
  await startDictation(page)
  await button(page, 'Завершить диктовку').click()
  await expect(task).toHaveValue(initial + ' Проверить сборку')
  await page.evaluate(() => window.fixtureAudio.audio.close())
  await startDictation(page)
  await page.keyboard.press('Escape')
  await expect(task).toHaveCount(0)
  await expect.poll(() => page.evaluate(() => window.fixtureAudio.stream.getTracks()[0].readyState)).toBe('ended')
  expect(recordings).toHaveLength(1)
  await page.evaluate(() => window.fixtureAudio.audio.close())
})

test('diagnostic dictation replaces the selection and waits for review before opening the draft', async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 740 })
  const { task, recordings, submitted } = await analysisFixture(page)
  const open = button(page, 'Открыть черновик')
  await task.fill('Сначала это затем тесты')
  await task.evaluate(field => field.setSelectionRange(8, 11))
  await expect(open).toBeEnabled()
  await startDictation(page)
  await expect(task).not.toBeEditable()
  await expect(open).toBeDisabled()
  let release
  const gate = new Promise(resolve => { release = resolve })
  await page.route('**/api/inputs/transcribe?binding=*', async route => { await gate; return route.fallback() })
  await button(page, 'Завершить диктовку').click()
  await expect(page.getByLabel('Распознавание речи')).toBeVisible()
  await expect(open).toBeDisabled()
  release()
  await expect(task).toHaveValue('Сначала Проверить сборку затем тесты')
  await expect(task).toBeFocused()
  await task.press(',')
  await open.click()
  await expect(editor(page)).toHaveValue(/^Сначала Проверить сборку, затем тесты\n\nСводка по чату/)
  expect(recordings).toHaveLength(1)
  expect(submitted).toHaveLength(0)
  await page.evaluate(() => window.fixtureAudio.audio.close())
})

// Control permission, track state and worklet delivery independently, without a real device.
async function delayedMicrophone(page, scope = page) {
  await page.evaluate(() => {
    const track = { readyState: 'live', enabled: true, muted: false, stop() { this.readyState = 'ended' } }
    const stream = { getTracks: () => [track], getAudioTracks: () => [track] }
    const mic = window.mic = { track }
    Object.defineProperty(navigator, 'mediaDevices', { configurable: true, value: {
      getUserMedia: () => new Promise(resolve => { mic.grant = () => resolve(stream) }),
    } })
    window.AudioContext = class {
      state = 'running'
      audioWorklet = { addModule: async () => { mic.loaded = true } }
      async resume() { mic.resumed = true }
      async close() { mic.closed = true }
      createMediaStreamSource() { return { connect: node => node } }
    }
    window.AudioWorkletNode = class {
      port = { close() {}, postMessage: () => mic.push([], true) }
      connect() {
        mic.push = (data, done = false) => this.port.onmessage({ data: {
          samples: new Int16Array(data), peak: typeof data === 'number' || done ? 0 : 0.25, done,
        } })
      }
      disconnect() {}
    }
  })
  await button(scope, 'Диктовка').click()
  await page.waitForFunction(() => window.mic.grant && window.mic.resumed && window.mic.loaded)
}

test('custom answer dictation targets one field and waits for explicit submission', async ({ page }) => {
  const { data, recordings } = await fixture(page)
  data['chats/c1'].pending = [{
    id: 'd', runId: 'r', generation: '1', revision: '1', kind: 'question',
    questions: [
      { id: 'a', text: 'Plan', allowText: true, options: [{ id: 'x', label: 'Default' }] },
      { id: 'b', text: 'Detail' },
    ],
  }]
  await page.reload()
  const plan = page.getByRole('group', { name: 'Plan', exact: true })
  const detail = page.getByRole('group', { name: 'Detail', exact: true })
  const submit = button(page, 'Ответить')
  await detail.getByRole('textbox').fill('Draft')
  await delayedMicrophone(page, detail)
  await button(detail, 'Отменить диктовку').click()
  await page.evaluate(() => window.mic.grant())
  await expect(detail.getByRole('textbox')).toHaveValue('Draft')
  await plan.getByRole('radio').click()
  await delayedMicrophone(page, plan)
  await page.evaluate(() => window.mic.grant())
  await page.waitForFunction(() => window.mic.push)
  await page.evaluate(() => window.mic.push([8192, -8192]))
  await expect(plan.getByLabel('Идёт запись')).toBeVisible()
  await expect(submit).toBeDisabled()
  await expect(button(detail, 'Диктовка')).toBeDisabled()
  await button(plan, 'Завершить диктовку').click()
  await expect(plan.getByRole('textbox')).toHaveValue('Проверить сборку')
  await expect(plan.getByRole('radio')).not.toBeChecked()
  await expect(editor(page)).toHaveValue('')
  expect(recordings).toHaveLength(1)
  const sent = page.waitForRequest('**/api/chats/c1/respond')
  await submit.click()
  expect((await sent).postDataJSON().response.answers).toEqual({ a: 'Проверить сборку', b: 'Draft' })
})

test('dictation waits for live audio and keeps the first samples while the binding loads', async ({ page }) => {
  const { recordings } = await fixture(page)
  // WebKit can omit Blob bodies from intercepted requests. Inspect the actual WAV before fetch.
  await page.evaluate(() => {
    const fetch = window.fetch
    window.fetch = async (url, init) => {
      if (init?.body instanceof Blob) window.wav = await init.body.arrayBuffer()
      return fetch(url, init)
    }
  })
  let respond
  await page.route('**/api/inputs/transcribe', route => { respond = () => route.fulfill({ json: { binding: 'mic' } }) })
  await delayedMicrophone(page)
  await page.evaluate(() => window.mic.grant())
  await page.waitForFunction(() => window.mic.push)
  const spinner = page.getByLabel('Подключение микрофона')
  await expect(spinner).toBeVisible()
  await page.evaluate(() => {
    window.mic.push(16000)
    window.mic.push([8192, -8192, 1])
  })
  await expect(spinner).toBeVisible()
  await expect.poll(() => typeof respond).toBe('function')
  await respond()
  await expect(page.getByLabel('Идёт запись')).toBeVisible()
  await button(page, 'Завершить диктовку').click()
  await expect(editor(page)).toHaveValue('Проверить сборку')
  expect(recordings).toHaveLength(1)
  expect(await page.evaluate(() => Array.from(new Int16Array(window.wav, 44 + 32000)))).toEqual([8192, -8192, 1])
})

test('dictation distinguishes a muted track, startup zeros, sustained silence and a signal', async ({ page }) => {
  await fixture(page)
  await delayedMicrophone(page)
  await page.evaluate(() => window.mic.grant())
  await page.waitForFunction(() => window.mic.push)
  const spinner = page.getByLabel('Подключение микрофона')
  await page.evaluate(() => {
    window.mic.track.muted = true
    window.mic.push(32000)
    window.mic.push([8192])
    window.mic.track.muted = false
    window.mic.push(16000)
  })
  await expect(spinner).toBeVisible()
  await expect(page.getByLabel('Идёт запись')).toHaveCount(0)
  await page.evaluate(() => window.mic.push(8000))
  await expect(page.getByText('Тихо', { exact: true })).toBeVisible()
  await expect(button(page, 'Завершить диктовку')).toBeEnabled()
  await page.evaluate(() => window.mic.push([8192]))
  await expect(page.getByLabel('Идёт запись')).toBeVisible()
  await button(page, 'Отменить диктовку').click()
})

test('dictation releases a late permission grant after cancellation or a failed binding', async ({ page }) => {
  const { recordings } = await fixture(page)
  await delayedMicrophone(page)
  await button(page, 'Отменить диктовку').click()
  await page.evaluate(() => window.mic.grant())
  await page.waitForFunction(() => window.mic.closed && window.mic.track.readyState === 'ended')
  await page.route('**/api/inputs/transcribe', route => route.fulfill({ status: 409, json: { error: 'Нет подключения' } }))
  await delayedMicrophone(page)
  await expect(page.getByText('Нет подключения', { exact: true })).toBeVisible()
  await page.evaluate(() => window.mic.grant())
  await page.waitForFunction(() => window.mic.closed && window.mic.track.readyState === 'ended')
  await expect(button(page, 'Диктовка')).toBeEnabled()
  expect(recordings).toHaveLength(0)
})

test('dictation times out without input and never uploads an empty recording', async ({ page }) => {
  const { recordings } = await fixture(page)
  await page.clock.install()
  const binding = page.waitForResponse('**/api/inputs/transcribe')
  await delayedMicrophone(page)
  await binding
  await page.evaluate(() => window.mic.grant())
  await page.waitForFunction(() => window.mic.push)
  await page.clock.fastForward(8500)
  await expect(page.getByText(/Нет данных с микрофона/)).toBeVisible()
  await expect(button(page, 'Диктовка')).toBeEnabled()
  expect(await page.evaluate(() => window.mic.track.readyState)).toBe('ended')
  expect(recordings).toHaveLength(0)
})

test('a failed send keeps the same file and idempotency key on retry', async ({ page }) => {
  const { files, submitted } = await fixture(page)
  let first
  await page.route('**/api/chats/c1/messages', route => {
    first = route.request().postDataJSON()
    return route.fulfill({ status: 503, json: { error: 'Ошибка доставки' } })
  }, { times: 1 })
  await page.locator('input[type=file]').setInputFiles({ name: 'лог.txt', mimeType: 'text/plain', buffer: Buffer.from('ok') })
  await button(page, 'Отправить').click()
  await expect(page.getByText('Ошибка доставки')).toBeVisible()
  await expect(button(page, 'Убрать лог.txt')).toBeVisible()
  await button(page, 'Отправить').click()
  await expect.poll(() => submitted).toEqual([first])
  expect(files).toHaveLength(1)
  await expect(button(page, 'Убрать лог.txt')).toHaveCount(0)
})

test('sent files download only on click from the current chat', async ({ page }) => {
  await fixture(page)
  const chat = '00000000-0000-4000-8000-000000000001'
  const job = '00000000-0000-4000-8000-000000000002'
  const file = '00000000-0000-4000-8000-000000000003'
  let requests = 0
  await page.route('**/api/chats/' + chat, route => route.fulfill({ json: {
    chat: { ...target, id: chat, title: 'Отправлено', status: 'idle' }, queue: [],
    messages: [{ id: job, role: 'user', text: '📎 shot.png', files: [{ id: file, name: 'shot.png', mediaType: 'image/png', sizeBytes: 4 }] }],
  } }))
  await page.route('**/api/chats/' + chat + '/inputs/' + job + '/' + file, route => {
    requests++
    return route.fulfill({ contentType: 'application/octet-stream', body: 'file' })
  })
  await page.goto('/?chat=' + chat)
  await expect(button(page, 'shot.png')).toBeVisible()
  expect(requests).toBe(0)
  const download = page.waitForEvent('download')
  await button(page, 'shot.png').click()
  expect((await download).suggestedFilename()).toBe('shot.png')
  expect(requests).toBe(1)
})

test('cancelling dictation releases the track without uploading', async ({ page }) => {
  const { recordings } = await fixture(page)
  await editor(page).fill('Исходный текст')
  await page.evaluate(() => {
    navigator.mediaDevices.getUserMedia = async () => {
      const audio = new AudioContext()
      const output = audio.createMediaStreamDestination()
      window.fixtureAudio = { stream: output.stream, audio, output }
      return window.fixtureAudio.stream
    }
  })
  await button(page, 'Диктовка').click()
  await expect(page.getByText('Тихо', { exact: true })).toBeVisible()
  await expect(button(page, 'Завершить диктовку')).toBeVisible()
  await page.evaluate(() => {
    const { audio, output } = window.fixtureAudio
    const osc = audio.createOscillator()
    osc.connect(output)
    osc.start()
  })
  await expect(page.getByLabel('Идёт запись')).toBeVisible()
  await button(page, 'Отменить диктовку').click()
  await expect(editor(page)).toHaveValue('Исходный текст')
  expect(recordings).toHaveLength(0)
  expect(await page.evaluate(() => window.fixtureAudio.stream.getTracks()[0].readyState)).toBe('ended')
  await page.evaluate(() => window.fixtureAudio.audio.close())
})

async function speechFixture(page, replies, { maxCharacters = 4000, longParts = Infinity } = {}) {
  const { data } = await fixture(page)
  data['chats/c1'].chat.status = 'idle'
  data['chats/c1'].messages = replies.map((text, i) => ({ role: 'assistant', id: 'run' + i + ':result', text }))
  const spoken = []
  let bindings = 0
  await page.route('**/api/inputs/speech', route => {
    const request = route.request()
    if (request.method() === 'GET') {
      bindings++
      return route.fulfill({ json: { binding: 'speaker', maxCharacters } })
    }
    expect(bindings).toBeGreaterThan(0)
    const { text, binding } = request.postDataJSON()
    expect(binding).toBe('speaker')
    expect(text.length).toBeLessThanOrEqual(maxCharacters)
    spoken.push(text)
    const bytes = spoken.length <= longParts ? 48000 * 20 : 4800
    return route.fulfill({ contentType: 'audio/pcm;rate=24000', body: Buffer.alloc(bytes) })
  })
  await page.reload()
  await expect(button(page, 'Озвучить ответ')).toHaveCount(replies.length)
  const player = page.getByRole('group', { name: 'Озвучивание ответа', exact: true })
  await expect(player).toHaveCount(0)
  expect(bindings).toBe(0)
  expect(spoken).toEqual([])
  // Track actual Web Audio starts. Pause/resume must keep the same source.
  await page.evaluate(() => {
    window.speechContexts = []
    const start = AudioBufferSourceNode.prototype.start
    AudioBufferSourceNode.prototype.start = function (...args) {
      window.speechContexts.push(this.context)
      return start.apply(this, args)
    }
  })
  const states = () => page.evaluate(() => window.speechContexts.map(context => context.state))
  return { player, spoken, states }
}

test('the mobile player above the draft can pause, resume and stop a paused reply', async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 740 })
  const { player, spoken, states } = await speechFixture(page, ['Тест ответа'])
  await editor(page).fill('Мой черновик')
  await button(page, 'Озвучить ответ').click()
  await expect.poll(states).toEqual(['running'])
  await expect(player).toBeInViewport()
  const box = await player.boundingBox()
  expect(box.y + box.height).toBeLessThanOrEqual((await editor(page).boundingBox()).y)
  expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(360)
  await button(player, 'Приостановить озвучивание').click()
  await expect.poll(states).toEqual(['suspended'])
  await button(player, 'Продолжить озвучивание').click()
  await expect.poll(states).toEqual(['running'])
  await button(player, 'Приостановить озвучивание').click()
  await expect.poll(states).toEqual(['suspended'])
  await button(player, 'Остановить озвучивание').click()
  await expect.poll(states).toEqual(['closed'])
  await expect(player).toHaveCount(0)
  await expect(button(page, 'Озвучить ответ')).toBeVisible()
  await expect(editor(page)).toHaveValue('Мой черновик')
  expect(spoken).toEqual(['Тест ответа'])
})

test('selecting another reply replaces playback and its header can stop it', async ({ page }) => {
  const { player, spoken, states } = await speechFixture(page, ['Первый ответ', 'Второй ответ'])
  const first = page.getByRole('article').filter({ hasText: 'Первый ответ' })
  const second = page.getByRole('article').filter({ hasText: 'Второй ответ' })
  await button(first, 'Озвучить ответ').click()
  await expect.poll(states).toEqual(['running'])
  await button(second, 'Озвучить ответ').click()
  await expect.poll(states).toEqual(['closed', 'running'])
  await expect(player).toHaveCount(1)
  await expect(button(first, 'Озвучить ответ')).toBeVisible()
  await button(second, 'Остановить озвучивание ответа').click()
  await expect.poll(states).toEqual(['closed', 'closed'])
  await expect(player).toHaveCount(0)
  expect(spoken).toEqual(['Первый ответ', 'Второй ответ'])
})

test('long final answers respect the provider limit and stopping skips remaining requests', async ({ page }) => {
  const parts = ['Начало'.repeat(300) + '.', ' ' + 'Дальше'.repeat(300) + '.', ' ' + 'Конец'.repeat(100)]
  const { player, spoken, states } = await speechFixture(page, [parts.join('')], { maxCharacters: 2000, longParts: 1 })
  const play = button(page, 'Озвучить ответ')
  await play.click()
  await expect.poll(states).toEqual(['running'])
  await button(player, 'Остановить озвучивание').click()
  await play.click()
  await expect.poll(() => spoken.length).toBe(4)
  await expect(play).toBeVisible()
  await expect(player).toHaveCount(0)
  expect(spoken).toEqual([parts[0], ...parts])
})
