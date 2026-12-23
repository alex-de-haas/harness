import { expect, test } from '@playwright/test'

const btn = (page, name) => page.getByRole('button', { name, exact: true })
async function fixture(page) {
  const calls = []
  const workspace = { id:'w', title:'Новая область' }
  const chat = { id: 'chat', workspaceId: workspace.id, title: 'Проверка', status: 'idle', model: 'one', effort: null, connectionId: 'conn', profileId: null }
  const metrics = { used: 400, max: 1000, estimated: false }
  const base = { name:'read_file', input:16, duration:203, state:'completed', signature:'same', output:260 }
  const turn = { id:'first', input:10, output:40, context:metrics, calls:[{...base,id:31}] }
  const responses = {
    'auth/me': { active:true, userId:'test', appId:'haas.harness', hostRole:'host.admin' },
    chats: { chats:[chat], workspaces:[workspace] },
    'workspaces/w': { workspace },
    'chats/chat': { chat, messages:[{ id:'1',role:'assistant',text:'Ответ' }], queue:[], metrics },
    'chats/chat/usage': { rows:[{label:'Daily',remaining:47,unit:'%'}] },
    connections: { connections:[{id:'conn',provider:'Agent',name:'Local',ready:true,models:[{id:'one',name:'Model',efforts:[]}]}] },
    profiles: { profiles:[] },
    'chats/chat/diagnostics/requests/second': {requests:[{index:1, inputTokens:50,outputTokens:4,cachedInputTokens:30}]},
    'chats/chat/diagnostics': {title:'Проверка', turns:[turn,{...turn,id:'second',
      provider:'test.provider',model:'test-model',inputTokens:50,outputTokens:4,requests:1,
      usage:{inputTokens:50,outputTokens:4,cachedInputTokens:30,reasoningOutputTokens:2},calls:[{
      ...base, id:32, state:'failed', truncated:true, outputTruncated:true,
      output:1048576, outputStored:720, outputTokens:207986, outputSource:'tokenizer', inputTokens:5, inputSource:'reported',
    }]}]},
    'workspaces/w/diagnostics': {title:'Новая область',chats:[{id:'chat',title:'Проверка',turns:2,errors:1,calls:2,tokens:164,estimated:true}]},
  }
  await page.route('**/api/**', route => {
    const path = new URL(route.request().url()).pathname.slice(5)
    if (/diagnostics\/\d+$/.test(path)) {
      calls.push(path)
      return route.fulfill({ json:{arguments:'{"path":"cache.rs"}',output:'fn main() {}'.repeat(60),outputHeadBytes:360} })
    }
    return route.fulfill({json:responses[path] ?? {}})
  })
  return calls
}

for (const width of [320,390,1280]) {
  test('diagnostics load tool details vertically and navigate repeats at ' + width, async ({page}) => {
    await page.setViewportSize({width,height:820})
    const calls = await fixture(page)
    await page.goto('/?chat=chat')
    await expect(page.getByText('Осталось 47%')).toBeVisible()
    await btn(page,'Диагностика').click()
    await page.getByText(/test-model/).click()
    await expect(page.getByText('Запрос №1')).toBeVisible()
    await expect(page.getByText('Доля кеша').first()).toBeVisible()
    expect(await page.locator('.dg').evaluate(e => e.scrollWidth - e.clientWidth)).toBeLessThanOrEqual(1)
    await page.getByText(/test-model/).click()
    await btn(page,'Ошибки 1').click()
    await expect(page.getByLabel('Ошибка', {exact:true})).toBeVisible()
    await expect(page.getByLabel('Усечён результат')).toBeVisible()
    await expect(page.locator('.dg-row .dg-tokens')).toHaveText(/207\s991/)
    if (width > 1000) {
      await expect(page.locator('.dg-row .dg-output')).toHaveText('1 МБ')
      await page.getByLabel('Усечён результат').hover()
      await expect(page.getByRole('tooltip')).toContainText('Усечён результат в диагностике')
    }
    expect(calls).toEqual([])
    await btn(page,'read_file · вызов №2').click()
    const details = page.locator('.dg-detail pre')
    await expect(details).toHaveCount(2)
    const [input,output] = await details.evaluateAll(items => items.map(e => e.getBoundingClientRect().toJSON()))
    expect(input.bottom).toBeLessThan(output.top)
    expect(input.width).toBeCloseTo(output.width)
    expect(output.right).toBeLessThanOrEqual(width)
    await expect(page.getByText('Фрагмент · 720 Б')).toBeVisible()
    await expect(page.getByText(/Пропущено/)).toBeVisible()
    expect(await page.locator('.dg-data').evaluateAll(rows => Math.max(...rows.map(e => e.scrollWidth - e.clientWidth)))).toBeLessThanOrEqual(1)
    expect(calls).toEqual(['chats/chat/diagnostics/32'])
    await btn(page,'Повтор вызова №1').click()
    await expect(btn(page,'read_file · вызов №1')).toHaveAttribute('aria-expanded','true')
    await btn(page,'Сводка по области').click()
    await expect(page.getByText('Ходы 2')).toBeVisible()
    await btn(page,'Вернуться в чат').click()
    await expect(page.getByText('Осталось 47%')).toBeVisible()
  })
}

test('diagnostic retention changes only the threshold and clears only after explicit confirmation', async ({page}) => {
  await fixture(page)
  let state = { days:30, bytes:10240, calls:9, eligibleBytes:4096, eligibleCalls:4 }
  const mutations = []
  await page.route('**/api/settings/diagnostics**', route => {
    const request = route.request()
    if (request.method() !== 'GET') {
      mutations.push([request.method(),new URL(request.url()).pathname,request.postDataJSON()])
      if (request.method() === 'PUT') state = { ...state, days:60, eligibleBytes:2048, eligibleCalls:2 }
      if (request.method() === 'POST') state = { ...state, bytes:8192, calls:7, eligibleBytes:0, eligibleCalls:0 }
    }
    return route.fulfill({ json:state })
  })
  await page.goto('/?screen=profiles')
  await btn(page,'Диагностика').click()
  await expect(page.getByText(/Автоматического удаления нет/)).toBeVisible()
  const days = page.getByRole('spinbutton', { name: /Возраст/ })
  await expect(days).toHaveValue('30')
  await expect(page.getByText('4 КБ', { exact: true })).toBeVisible()
  await days.fill('0')
  await expect(btn(page,'Сохранить')).toBeDisabled()
  await days.fill('3651')
  await expect(btn(page,'Сохранить')).toBeDisabled()
  await days.fill('60')
  await expect(btn(page,'Очистить данные')).toBeDisabled()
  await btn(page,'Сохранить').click()
  await expect(page.getByText('2 КБ', { exact: true })).toBeVisible()
  await btn(page,'Очистить данные').click()
  await expect(page.getByRole('dialog')).toContainText('старше 60 дней')
  await btn(page,'Отмена').click()
  expect(mutations).toEqual([['PUT','/api/settings/diagnostics',{days:60}]])
  await btn(page,'Очистить данные').click()
  await btn(page,'Очистить').click()
  await expect(page.getByText('8 КБ', { exact: true })).toBeVisible()
  await expect(btn(page,'Очистить данные')).toBeDisabled()
  expect(mutations).toEqual([
    ['PUT','/api/settings/diagnostics',{days:60}],
    ['POST','/api/settings/diagnostics/clear',{days:60,confirm:true}],
  ])
})

test('one click drafts only the selected turn reference and leaves profile choice to the composer', async ({page}) => {
  const calls = await fixture(page)
  await page.route('**/api/profiles', route => route.fulfill({ json:{ profiles:[
    { id:'review', name:'Аналитик', model:'one', connectionId:'conn', effort:null, instructions:'', mcpLaunch:false },
  ] } }))
  await page.goto('/?chat=chat&screen=diagnostics')
  await page.getByRole('button', { name:/^Ход 2 ·/ }).click()
  await btn(page,'read_file · вызов №2').click()
  await expect(page.getByText(/cache\.rs/)).toBeVisible()
  await btn(page,'Анализ статистики').click()
  const draft = page.getByRole('textbox', { name:'Сообщение' })
  await expect(draft).toHaveValue(/get_usage_statistics\(\{"chatId":"chat","turnId":"second"\}\)/)
  await expect(page.getByRole('dialog')).toHaveCount(0)
  expect(await draft.inputValue()).not.toMatch(/cache\.rs|fn main|read_file|207|Сводка/)
  await expect(page).toHaveURL(/workspace=w/)
  await btn(page,'Без профиля').click()
  await page.getByRole('dialog').getByRole('combobox', { name: 'Профиль' }).click()
  await page.getByRole('option', { name: 'Аналитик', exact: true }).click()
  await btn(page,'Применить').click()
  await expect(btn(page,'Аналитик')).toBeVisible()
  expect(calls).toEqual(['chats/chat/diagnostics/32'])
})

test('explicit analysis includes excerpts of the opened tool only', async ({page}) => {
  const calls = await fixture(page)
  const sent = []
  page.on('request', request => {
    if (request.method() === 'POST' && request.postData()?.includes('cache.rs')) sent.push(request.url())
  })
  await page.goto('/?chat=chat&screen=diagnostics')
  await btn(page,'read_file · вызов №2').click()
  await btn(page,'Подготовить анализ вызова').click()
  const draft = page.getByRole('textbox', { name:'Сообщение' })
  await expect(draft).toHaveValue(/cache\.rs/)
  expect(await draft.inputValue()).toContain('fn main')
  expect(calls).toEqual(['chats/chat/diagnostics/32'])
  expect(sent).toEqual([])
})

for (const width of [360,1280]) {
  test('workspace analysis stays editable until manual submit at ' + width, async ({page}) => {
    await page.setViewportSize({width,height:800})
    await fixture(page)
    const submissions = []
    await page.route('**/api/chats', route => {
      if (route.request().method() === 'GET') return route.fallback()
      submissions.push(route.request().postDataJSON())
      return route.fulfill({ json:{id:'new'} })
    })
    await page.goto('/?chat=chat&screen=diagnostics')
    await btn(page, 'Сводка по области').click()
    await btn(page, 'Анализ статистики').click()
    const draft = page.getByRole('textbox', { name:'Сообщение' })
    await expect(draft).toHaveValue(/get_usage_statistics\(\{"workspaceId":"w"\}\)/)
    await expect(page.getByRole('dialog')).toHaveCount(0)
    await expect(page).toHaveURL(/workspace=w/)
    await draft.fill('')
    await expect(btn(page,'Отправить')).toBeDisabled()
    await draft.fill('Мой запрос')
    expect(submissions).toEqual([])
    await btn(page,'Отправить').click()
    await expect.poll(() => submissions).toEqual([expect.objectContaining({workspaceId:'w',text:'Мой запрос',profileId:null})])
  })
}
