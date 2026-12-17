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
      window.fixtureAudio = { stream: audio.createMediaStreamDestination().stream, audio }
      return window.fixtureAudio.stream
    }
  })
  await button(page, 'Диктовка').click()
  await expect(button(page, 'Завершить диктовку')).toBeVisible()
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
