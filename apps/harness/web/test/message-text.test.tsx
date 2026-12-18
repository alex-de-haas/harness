// @vitest-environment jsdom
import { cleanup, render } from '@testing-library/react'
import { afterEach, expect, it } from 'vitest'
import { mentions } from '../src/InputMenu'
import { ReplyBody, UserText } from '../src/MessageText'
import { Directory } from '../src/ui'

afterEach(cleanup)

const app = 'com.haas.project-manager'
const icon = '/api/apps/' + app + '/assets/icon.png'
const directory = { origin: 'https://core.test', apps: {
  [app]: { name: 'Project Manager', icon },
  'demo.app': { name: 'Демо', icon: 'https://external.test/icon' },
} }

it('preserves selected IDs through formatting but never attaches manual mentions', () => {
  for (const token of ['@demo.app.', '(@demo.app)', '**@demo.app**', '__@demo.app__', '`@demo.app`', '|@demo.app|']) {
    expect(mentions(token, ['demo.app', app])).toEqual(['demo.app'])
    expect(mentions(token, [])).toEqual([])
  }
  expect(mentions('demo.app user@demo.app @demo.app.extra @demo.app/file', ['demo.app'])).toEqual([])
})

it('groups leading context and keeps inline mentions, Markdown and punctuation in place', () => {
  const text = '@demo.app\n@removed.app\nПроверь **@' + app + '**, затем demo.app.'
  const { container } = render(<Directory value={directory}>
    <UserText text={text} appIds={['demo.app', 'removed.app', app]} />
  </Directory>)
  const chips = Array.from(container.querySelectorAll('.app-mention'))
  expect(chips.map(chip => chip.textContent)).toEqual(['Демо', 'removed.app', 'Project Manager', 'Демо'])
  expect(chips.map(chip => chip.getAttribute('data-attached'))).toEqual(['true', 'true', 'true', 'false'])
  expect(container.querySelectorAll('.app-context .app-mention')).toHaveLength(2)
  expect(container.querySelector('strong img')?.getAttribute('src')).toBe(directory.origin + icon)
  expect(container.querySelectorAll('img')).toHaveLength(1)
  expect(container.querySelector('p')?.textContent).toBe('Проверь Project Manager, затем Демо.')
})

it('distinguishes manual references from context on history and catalog updates', () => {
  const text = 'Проверь @demo.app и ' + app + ', Project Manager, @unknown.app'
  const { container, rerender } = render(<UserText text={text} />)
  expect(container.textContent).toBe(text)
  const prompt = (appIds?: string[]) => <Directory value={directory}><UserText text={text} appIds={appIds} /></Directory>
  rerender(prompt())
  expect(container.querySelectorAll('[data-attached=false]')).toHaveLength(2)
  expect(container.textContent).toBe('Проверь Демо и Project Manager, Project Manager, @unknown.app')
  rerender(prompt(['demo.app']))
  expect(container.querySelector('[data-attached=true]')?.getAttribute('title')).toBe('demo.app · Добавлено в контекст')
  expect(container.querySelector('[data-attached=false]')?.getAttribute('title')).toContain(app)
})

it('leaves email, paths, links, code, larger identifiers and assistant text alone', () => {
  const text = [
    'user@demo.app /demo.app demo.app/file x.demo.app demo.app-test demo.app_1 ядроdemo.app @demo.appя',
    '[demo.app](https://demo.app) `@demo.app`', '', '```', 'demo.app', '```',
  ].join('\n')
  const { container } = render(<Directory value={directory}>
    <UserText text={text} />
    <ReplyBody text="**@demo.app**" />
  </Directory>)
  expect(container.querySelector('.app-mention')).toBeNull()
  expect(container.querySelector('pre code')?.textContent).toBe('demo.app\n')
  expect(container.querySelector('.prose strong')?.textContent).toBe('@demo.app')
})

it('keeps explicit context visible outside code and links, even on a mention-only prompt', () => {
  for (const text of ['@demo.app', '`@demo.app`', '[@demo.app](https://example.org)', '    @demo.app']) {
    const { container } = render(<UserText text={text} appIds={['demo.app']} />)
    expect(container.querySelector('.app-context [data-attached=true]')?.textContent).toBe('demo.app')
    if (text !== '@demo.app') expect(container.querySelector('code, a')?.textContent?.trim()).toBe('@demo.app')
  }
})

it('falls back to the original text if Markdown would leave the prompt empty', () => {
  for (const body of ['[ERROR]: Timeout', '![](https://example.org/a.png)', '#']) {
    const { container } = render(<UserText text={'@demo.app ' + body} appIds={['demo.app']} />)
    expect(container.querySelector('p')?.textContent).toBe(body)
    expect(container.querySelector('img')).toBeNull()
  }
})

it('renders lists, escapes HTML and never loads Markdown images or unsafe links', () => {
  const text = '- [x] **done**\n- [link](javascript:alert)\n\n![photo](https://external.test/image)\n\n<script>bad()</script>'
  const { container } = render(<UserText text={text} />)
  expect(container.querySelector('li strong')?.textContent).toBe('done')
  expect(container.querySelector('script, img, a[href^="javascript:"]')).toBeNull()
  expect(container.textContent).toContain('photo')
  expect(container.textContent).toContain('<script>bad()</script>')
})
