import { describe, expect, it } from 'vitest'
import { asSelection, different, groupMessages, initialTarget, isSend, route, settingsOf } from '../src/model'

const catalog = {
  connections: [
    { id: 'a', name: 'Unavailable', provider: 'Test', ready: false, models: [] },
    { id: 'b', name: 'Ready', provider: 'Test', ready: true, models: [
      { id: 'm', name: 'Agent', efforts: ['low','high'], defaultEffort: 'high' },
    ] },
  ],
  profiles: [{ id: 'p', name: 'Research', instructions: 'Study', mcpLaunch: false, connectionId: 'b', model: 'm', effort: 'low' }],
}

describe('new chats', () => {
  it('starts on a ready model with no profile even if profiles exist', () => {
    const target = initialTarget(catalog.connections)
    expect(target).toEqual({ connectionId: 'b', model: 'm', effort: 'high', profileId: null })
    expect(settingsOf(catalog, target).valid).toBe(true)
    expect(settingsOf(catalog, { ...target, effort: 'unknown' }).valid).toBe(false)
  })
  it('does not silently substitute a deleted or updated profile', () => {
    const target = asSelection(catalog.profiles[0])
    expect(Object.keys(target).sort()).toEqual(['connectionId', 'effort', 'model', 'profileId'])
    expect(different({ ...target, profileId: null }, target)).toBe(true)
    expect(settingsOf(catalog, target).valid).toBe(true)
    expect(settingsOf(catalog, { ...target, effort: 'high' }).valid).toBe(false)
    expect(settingsOf({ ...catalog, profiles: [] }, target).valid).toBe(false)
  })
  it('groups only consecutive tool results', () => {
    expect(groupMessages([
      { id: 'a', role: 'tool', text: 'test' }, { id: 'b', role: 'tool', text: 'test' },
      { id: 'c', role: 'assistant', text: 'reply' }, { id: 'd', role: 'tool', text: 'test' },
    ]).map(group => group.length)).toEqual([2,1,1])
  })
  it('accepts a draft but never a path disguised as a chat ID', () => {
    expect(route(new URL('https://app.test/assistant?chat=..#draft=a%2Bb'))).toEqual({ compact: true, chat: '', draft: 'a+b' })
  })
  it('sends on Enter only, respecting composition and line breaks', () => {
    const event = { key: 'Enter', shiftKey: false, ctrlKey: false, metaKey: false, altKey: false, nativeEvent: { isComposing: false } }
    expect(isSend(event)).toBe(true)
    for (const modifier of ['shiftKey', 'ctrlKey', 'metaKey', 'altKey']) expect(isSend({ ...event, [modifier]: true })).toBe(false)
    expect(isSend({ ...event, nativeEvent: { isComposing: true } })).toBe(false)
  })
})
