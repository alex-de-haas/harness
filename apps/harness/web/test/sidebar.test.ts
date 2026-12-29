// @vitest-environment jsdom
import { expect, it } from 'vitest'
import { readSidebar } from '../src/useSidebar'

function stream(...frames: string[]) {
  const bytes = new TextEncoder().encode(frames.join(''))
  return new ReadableStream<Uint8Array>({
    start(controller) {
      for (let i = 0; i < bytes.length; i += 3) controller.enqueue(bytes.slice(i, i + 3))
      controller.close()
    },
  })
}

const first = 'event: snapshot\ndata: {"chats":[{"id":"c","title":"Чат"}],"workspaces":[{"id":"a","pinned":false}]}\nid: 1\n\n'

it('decodes split UTF-8 frames, skips pings, merges rows and ignores an incomplete tail', async () => {
  const result = []
  const body = stream(first, ': ping\n\n',
    'event: patch\nid: 2\ndata: {"workspaces":{"updated":[{"id":"b","pinned":true}],"removed":[]}}\n\n',
    'id: 3\r\nevent: patch\r\ndata: {"chats":{"updated":[],"removed":["c"]}}\r\n\r\n',
    'id: 4\nevent: patch\ndata: {')
  for await (const snapshot of readSidebar(body, () => {})) result.push(snapshot)
  expect(result).toHaveLength(3)
  expect(result[0].chats[0].title).toBe('Чат')
  expect(result[1].chats).toBe(result[0].chats)
  expect(result[1].workspaces.map(area => area.id)).toEqual(['b', 'a'])
  expect(result[2].chats).toEqual([])
})

it('orders workspace updates within the same UTC second at full precision', async () => {
  const updated = ['Z', '.1Z', '.11Z', '.110000001Z'].map((suffix, index) => ({
    id: String(index), updatedAt: '2026-12-29T11:48:55' + suffix,
  }))
  const patch = { workspaces: { updated, removed: ['a'] } }
  const events = readSidebar(stream(first, 'id: 2\nevent: patch\ndata: ' + JSON.stringify(patch) + '\n\n'), () => {})
  const result = []
  for await (const snapshot of events) result.push(snapshot)
  expect(result[1].workspaces.map(row => row.id)).toEqual(['3', '2', '1', '0'])
})

it('rejects gaps before a potentially stale merged badge can be applied', async () => {
  const events = readSidebar(stream(first, 'id: 3\nevent: patch\ndata: {}\n\n'), () => {})
  await events.next()
  await expect(events.next()).rejects.toThrow('Пропущено')
})
