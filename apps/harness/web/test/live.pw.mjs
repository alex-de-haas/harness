import { expect, test } from '@playwright/test'

test('NDJSON reaches the chat before history catches up and the final reply replaces it once', async ({ page }) => {
  const chat = { id: 'c', title: 'Проверка потока', status: 'running', connectionId: 'conn', model: 'one', effort: null, profileId: null }
  const prompt = { id: 'job', role: 'user', text: 'Проверь сборку' }
  const reply = { id: 'job:message:answer', job: 'job', role: 'assistant', text: 'Проверяю сборку' }
  const frame = { job: 'job', sequence: '2', message: { ...reply, streaming: true } }
  const responses = {
    'auth/me': { active: true, userId: 'u', appId: 'haas.harness', hostRole: 'host.admin' },
    chats: { chats: [chat] },
    'chats/c': { chat, queue: [], messages: [prompt], live: { job: 'job', sequence: '1' } },
    connections: { connections: [{ id: 'conn', name: 'Основной', provider: 'Agent', ready: true, models: [{ id: 'one', name: 'One', efforts: [] }] }] },
    profiles: { profiles: [] }, areas: { areas: [] }, pulls: { pulls: [] },
    settings: { maxRuns: 4, instructions: '' },
  }
  await page.route('**/api/**', route => {
    const request = route.request()
    const path = new URL(request.url()).pathname.slice(5)
    if (request.method() === 'GET' && path === 'chats/c/live/job') {
      return route.fulfill({ contentType: 'application/x-ndjson', body: JSON.stringify(frame) + '\n' })
    }
    return route.fulfill({ json: responses[path] ?? {} })
  })

  await page.goto('/?chat=c')
  // Every history poll still returns only the prompt until the stream is visible.
  const replies = page.locator('article .prose')
  await expect(replies).toHaveText([reply.text])
  const pin = page.getByRole('button', { name: 'Закрепить ответ' })
  const consult = page.getByRole('button', { name: 'Консультация' })
  await expect(pin).toBeDisabled()
  await expect(consult).toBeDisabled()
  await expect(page.getByRole('button', { name: 'Копировать ответ' })).toBeEnabled()

  const final = { ...reply, text: 'Проверяю сборку. Все тесты прошли.' }
  chat.status = 'idle'
  responses['chats/c'] = { chat, queue: [], messages: [prompt, final] }
  await page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expect(replies).toHaveText([final.text])
  await expect(pin).toBeEnabled()
  await expect(consult).toBeEnabled()
})
