import { expect, it } from 'vitest'
import type { Message } from '../src/model'
import { describeCall, parseInput, patchExcerpt, summarize } from '../src/toolDisplay'

const edit: Message = {
  id: 'one', role: 'tool', text: 'FileChange', state: 'completed', durationMs: 120,
  fileChanges: {
    fileCount: 2, lines: { additions: 6, deletions: 1 }, partial: false, files: [
      { path: 'src/ru.ts', kind: 'add', lines: { additions: 4, deletions: 0 } },
      { path: 'src/en.ts', kind: 'update', lines: { additions: 2, deletions: 1 } },
    ],
  },
}

it('keeps multi-file calls together and sums repeated successful edits once per call', () => {
  expect(describeCall(edit)).toMatchObject({ label: 'ru.ts и en.ts', source: 'src' })
  expect(summarize([edit, { ...edit, id: 'two' }, { ...edit, state: 'running' },
    { ...edit, failed: true, state: 'failed' }, { ...edit, state: 'cancelled' }]))
    .toEqual({ errors: 2, running: true, ms: 600, partial: false, lines: { additions: 12, deletions: 2 } })
})

it('distinguishes partial totals, entirely unavailable counts and genuine zeroes', () => {
  const unknown = { ...edit, fileChanges: undefined }
  expect(summarize([unknown]).lines).toBeUndefined()
  expect(summarize([unknown, edit])).toMatchObject({ partial: true, lines: edit.fileChanges?.lines })
  const zero = { additions: 0, deletions: 0 }
  expect(summarize([{ ...edit, fileChanges: { ...edit.fileChanges!, lines: zero } }]).lines).toEqual(zero)
})

it('decodes aliases without guessing a server and limits patch excerpts', () => {
  const item: Message = { id: 'a', role: 'tool', text: 'mcp_61a1234567890abc__get_app' }
  expect(describeCall(item)).toMatchObject({ kind: 'tool', label: 'get_app', source: undefined })
  expect(describeCall({ ...item, toolSource: 'core' }).source).toBe('Core')
  expect(describeCall({ ...item, text: 'mcp__reader__find' })).toMatchObject({ label: 'find', source: 'reader' })
  expect(parseInput('{')).toBeNull()
  expect(patchExcerpt('update', '--- a\n+++ b\n@@ -1 +1 @@\n-Ж\n+Я')).toEqual(['-Ж', '+Я'])
  expect(patchExcerpt('add', 'line\n'.repeat(60))).toHaveLength(8)
})
