import { expect, test } from '@playwright/test'

const btn = (page, name) => page.getByRole('button', { name, exact: true })
async function fixture(page) {
  const calls = []
  const chat = { id: 'chat', workspaceId: 'w', title: 'Проверка', status: 'idle', model: 'one', effort: null, connectionId: 'conn', profileId: null }
  const metrics = { used: 400, max: 1000, estimated: false }
  const base = { name:'read_file', input:16, duration:203, state:'completed', signature:'same', output:260 }
  const turn = { id:'first', input:10, output:40, context:metrics, calls:[{...base,id:31}] }
  const responses = {
    'auth/me': { active:true, userId:'test', appId:'haas.harness', hostRole:'host.admin' },
    chats: { chats:[chat], workspaces:[{id:'w',title:'Новая область'}] },
    'chats/chat': { chat, messages:[{ id:'1',role:'assistant',text:'Ответ' }], queue:[], metrics },
    'chats/chat/usage': { rows:[{label:'Daily',remaining:47,unit:'%'}] },
    connections: { connections:[{id:'conn',provider:'Agent',name:'Local',ready:true,models:[{id:'one',name:'Model',efforts:[]}]}] },
    profiles: { profiles:[] },
    'chats/chat/diagnostics': {title:'Проверка', turns:[turn,{...turn,id:'second',calls:[{...base,id:32,state:'failed',truncated:true}]}]},
    'workspaces/w/diagnostics': {title:'Новая область',chats:[{id:'chat',title:'Проверка',turns:2,errors:1,calls:2,tokens:164,estimated:true}]},
  }
  await page.route('**/api/**', route => {
    const path = new URL(route.request().url()).pathname.slice(5)
    if (/diagnostics\/\d+$/.test(path)) {
      calls.push(path)
      return route.fulfill({ json:{arguments:'{"path":"cache.rs"}',output:'fn main() {}'.repeat(60)} })
    }
    return route.fulfill({json:responses[path] ?? {}})
  })
  return calls
}

for (const width of [390,1280]) {
  test('diagnostics load tool details vertically and navigate repeats at ' + width, async ({page}) => {
    await page.setViewportSize({width,height:820})
    const calls = await fixture(page)
    await page.goto('/?chat=chat')
    await expect(page.getByText('Осталось 47%')).toBeVisible()
    await btn(page,'Диагностика').click()
    await btn(page,'Ошибки 1').click()
    expect(calls).toEqual([])
    await btn(page,'read_file · вызов №2').click()
    const details = page.locator('.dg-detail pre')
    await expect(details).toHaveCount(2)
    const [input,output] = await details.evaluateAll(items => items.map(e => e.getBoundingClientRect().toJSON()))
    expect(input.bottom).toBeLessThan(output.top)
    expect(input.width).toBeCloseTo(output.width)
    expect(output.right).toBeLessThanOrEqual(width)
    expect(calls).toEqual(['chats/chat/diagnostics/32'])
    await btn(page,'Повтор вызова №1').click()
    await expect(btn(page,'read_file · вызов №1')).toHaveAttribute('aria-expanded','true')
    await btn(page,'Сводка по области').click()
    await expect(page.getByText('Ходы 2')).toBeVisible()
    await btn(page,'Вернуться в чат').click()
    await expect(page.getByText('Осталось 47%')).toBeVisible()
  })
}
