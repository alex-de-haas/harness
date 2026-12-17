import { expect, test } from '@playwright/test'

test('native agents load on demand and a check does not resubmit a prompt', async ({page}) => {
  const calls = []
  const answer = '**Ответ субагента**\n\n| Ситуация | Где видна карточка |\n|---|---|\n| Проверка | Wanted |\n| Готово | Медиатека |'
  const chat = { id:'c', title:'Восстановление', model:'one', connectionId:'conn', effort:null, profileId:null, status:'running' }
  const responses = {
    'auth/me': { active:true, userId:'u', appId:'haas.harness', hostRole:'host.admin' },
    chats:{chats:[chat]}, profiles:{profiles:[]},
    connections:{connections:[{id:'conn',provider:'Agent',name:'Основной',models:[{id:'one',name:'One',efforts:[]}]}]},
    'chats/c': {chat,queue:[],recovery:{job:'j',interrupted:true},messages:[
      {role:'user',text:'Исследуй',id:'j'},
      {role:'native',id:'j:native',job:'j',agents:[{id:'a',name:'Поиск',state:'succeeded'}]},
      {role:'assistant',id:'root',text:'Готово'},
    ]},
    'chats/c/runs/j/agents/a': {prompt:'Задача поиска',messages:['Проверяю `index.ts`',answer],response:answer,tools:[]},
  }
  await page.route('**/api/**',async route=>{
    const req=route.request()
    const path=new URL(req.url()).pathname.slice(5)
    if (path.endsWith('/agents/a') || req.method() !== 'GET') calls.push([path, req.postDataJSON()])
    return route.fulfill({ json: responses[path] ?? {id:'c',ok:true} })
  })
  await page.setViewportSize({width:390,height:800})
  await page.goto('/?chat=c')
  await page.getByText('Субагенты провайдера',{exact:false}).click()
  expect(calls).toHaveLength(0)
  await page.getByRole('button',{name:/Поиск.*Завершено/}).click()
  const details = page.locator('details').filter({ hasText: 'Субагенты провайдера' })
  await expect(details.locator('code')).toHaveText('index.ts')
  await expect(details.locator('strong')).toHaveText('Ответ субагента')
  await expect(details.getByRole('table')).toHaveCount(1)
  await expect(details.getByRole('columnheader')).toHaveText(['Ситуация', 'Где видна карточка'])
  await expect(details.getByRole('cell')).toHaveText(['Проверка', 'Wanted', 'Готово', 'Медиатека'])
  expect(await page.evaluate(()=>document.documentElement.scrollWidth)).toBeLessThanOrEqual(390)
  await page.getByRole('button',{name:'Проверить состояние'}).click()
  await expect.poll(()=>calls.length).toBe(2)
  expect(calls[1][0]).toBe('chats/c/runs/j/check')
  await page.getByRole('button',{name:'Новый контекст'}).click()
  await page.getByRole('combobox',{name:'Новый контекст'}).click()
  await page.getByRole('option', { name: 'Вся история', exact: true }).click()
  await page.getByRole('textbox',{name:'Сообщение'}).fill('Обсудим выводы')
  await page.getByRole('button',{name:'Отправить'}).click()
  await expect.poll(()=>calls.length).toBe(3)
  expect(calls[2][0]).toBe('chats/c/messages')
  expect(calls[2][1]).toMatchObject({text:'Обсудим выводы',freshSession:true,context:'all',connectionId:'conn'})
  expect(await page.evaluate(()=>document.documentElement.scrollWidth)).toBeLessThanOrEqual(390)
})
