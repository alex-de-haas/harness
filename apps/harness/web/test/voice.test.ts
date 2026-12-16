// @vitest-environment jsdom
import { expect, it } from 'vitest'
import { speechChunks } from '../src/Voice'

it('keeps sentences and words together when splitting long speech requests', () => {
  const sentence = 'Уже проверено. '.repeat(240).trimEnd()
  const rest = ' Ещё один абзац' + ' с подробностями'.repeat(50)
  expect([...speechChunks(sentence + rest)]).toEqual([sentence, rest])
  const word = 'а'.repeat(3998)
  expect([...speechChunks(word + ' слово')]).toEqual([word, ' слово'])
  expect([...speechChunks(' '.repeat(8001))]).toEqual([])
})

it('measures speech in UTF-16 units without cutting surrogate pairs or losing text', () => {
  const exact = '🔊'.repeat(2000)
  expect([...speechChunks(exact)]).toEqual([exact])
  const first = 'а'.repeat(3999)
  expect([...speechChunks(first + exact + 'конец')]).toEqual([first, exact, 'конец'])
})

it('honours a smaller provider limit for every part of a reply', () => {
  const text = 'Проверка. Продолжение. ' + '🔊'.repeat(50) + ' Это конец.'
  const parts = [...speechChunks(text, 21)]
  expect(parts[0]).toBe('Проверка.')
  expect(parts.join('')).toBe(text)
  for (const part of parts) {
    expect(part.length).toBeLessThanOrEqual(21)
    expect(part.trim()).not.toBe('')
    expect(part).not.toMatch(/^[\uDC00-\uDFFF]|[\uD800-\uDBFF]$/)
  }
})
