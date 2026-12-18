import { expect, test } from '@playwright/test'

const button = (parent, name) => parent.getByRole('button', { name, exact: true })

test('navigation keeps related chats together and finds messages outside the visible groups', async ({ page }) => {
  const connection = { connectionId: 'conn', model: 'one', effort: null, profileId: null }
  const chats = [
    { id: 'consult', title: 'Проверка', parentId: 'main', linkKind: 'consult', workspaceId: 'w' },
    { id: 'main', title: 'План', workspaceId: 'w', pendingCount: 2 },
    ...Array.from({ length: 5 }, (_, i) => ({ id: 'c' + i, title: 'Вопрос ' + i })),
  ].map(chat => ({ ...connection, status: 'idle', ...chat }))
  const workspaces = [{ id: 'w', title: 'Область', pinned: true }]
  const message = { id: 'msg', text: 'Найденный фрагмент', role: 'assistant' }
  const queries = []
  await page.route('**/api/**', route => {
    const request = route.request()
    const path = new URL(request.url()).pathname.slice(5)
    const send = json => route.fulfill({ json })
    if (path === 'auth/me') return send({ active: true, userId: 'u1', appId: 'haas.harness', hostRole: 'host.admin' })
    if (path === 'chats') return send({ chats, workspaces })
    if (path === 'workspaces/w') return send({ workspace: workspaces[0] })
    if (path.startsWith('chats/')) return send({
      chat: chats.find(c => c.id === path.slice(6)), messages: [message], queue: [],
    })
    if (path === 'profiles') return send({ profiles: [] })
    if (path === 'connections') return send({
      connections: [{ id: 'conn', name: 'Main', provider: 'Test', models: [{ id: 'one', name: 'Model', efforts: [] }] }],
    })
    if (path === 'search') {
      queries.push(request.postDataJSON())
      return send({ hits: [{ chatId: 'c4', messageId: message.id, excerpt: message.text }] })
    }
    return send({})
  })
  await page.goto('/')
  const nav = page.getByRole('navigation')
  await expect(nav.getByText('Вопрос 4')).toHaveCount(0)
  await button(nav, 'Требует внимания · Область · 2').click()
  await expect(button(nav, 'Область')).toHaveAttribute('aria-expanded', 'true')
  await expect(nav.locator('.nav-tree .nav-chat-link')).toHaveText(['План', 'Проверка'])
  await button(nav, 'Чаты').click()
  await page.keyboard.press('Control+k')
  const search = page.getByRole('dialog', { name: 'Поиск по чатам' })
  await search.getByRole('searchbox').fill('фрагмент')
  await search.getByText(message.text).click()
  await expect(nav.getByText('Вопрос 4')).toBeVisible()
  await expect(page).toHaveURL(/chat=c4/)
  expect(queries).toEqual([{ query: 'фрагмент' }])
})
