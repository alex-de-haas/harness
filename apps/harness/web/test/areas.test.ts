import { describe, expect, it } from 'vitest'
import type { Chat } from '../src/model'
import { changes, groupChats, previewLink, repositoryName, type Workspace } from '../src/workspaces'
import { githubPull, pullRows, pullStatus, type PullPage } from '../src/pulls'

const area: Workspace = { id: 'w', title: 'Workspace', pinned: false, completed: false, updatedAt: '' }
const chat: Chat = {
  id: 'c', title: 'Question', status: 'idle', model: 'm', profileId: null, connectionId: 'conn', effort: null, updatedAt: '',
}
const url = 'https://github.com/acme/demo/pull/42'

describe('workspace navigation', () => {
  it('groups chats once and aggregates current work and decisions separately', () => {
    const target = { ...area, pinned: true, id: 'a' }
    const running = { ...chat, id: 'running', workspaceId: 'a', status: 'running' as const }
    const question = { ...running, id: 'question', pendingCount: 2 }
    const { loose, folders } = groupChats([chat, running, question], [area, target])
    expect(loose).toEqual([chat])
    expect(folders).toEqual([
      { area: target, members: [running, question], pending: 2, running: true, finished: false },
      { area, members: [], pending: 0, running: false, finished: false },
    ])
  })

  it('orders workspaces by activity, keeping pins and the API order within each group', () => {
    const areas = [
      { ...area, id: 'done-pinned', completed: true, pinned: true },
      { ...area, id: 'idle-pinned', pinned: true },
      { ...area, id: 'done-new', completed: true },
      { ...area, id: 'waiting' },
      { ...area, id: 'active' },
      { ...area, id: 'queued' },
      { ...area, id: 'done-old', completed: true },
      { ...area, id: 'active-pinned', pinned: true },
      { ...area, id: 'active-older' },
    ]
    const running = (workspaceId: string): Chat => ({ ...chat, id: workspaceId, workspaceId, status: 'running' })
    const { folders } = groupChats([
      running('active-older'), running('active-pinned'), running('done-pinned'),
      { ...running('waiting'), pendingCount: 1 },
      { ...running('queued'), status: 'queued' },
      running('active'),
    ], areas)
    expect(folders.map(folder => folder.area.id)).toEqual([
      'active-pinned', 'active', 'active-older',
      'idle-pinned', 'waiting', 'queued',
      'done-pinned', 'done-new', 'done-old',
    ])
  })

  it('does not imply a clean worktree when local status is unavailable', () => {
    const tree = { id: 't', repository: 'https://github.com/acme/demo.git', apps: [], pullRequests: [], branch: 'feat' }
    expect(repositoryName(tree.repository)).toBe('demo')
    expect(changes(tree).count).toBeUndefined()
    expect(changes({ ...tree, sessionChanges: [{ path: 'a', status: 'M', lineStats: { additions: 2, deletions: 1 } }] }))
      .toMatchObject({ count: 1, stats: { additions: 2, deletions: 1 } })
  })

  it('accepts known GitHub PR links and safe preview URLs only', () => {
    expect(githubPull(url)).toEqual({ href: url, number: 42, repository: 'acme/demo' })
    expect(previewLink('http://127.0.0.1:8123/')).toBe('http://127.0.0.1:8123/')
    for (const invalid of ['javascript:alert(1)', '//invalid/', 'https://user:pass@github.com/acme/demo/pull/42']) {
      expect(previewLink(invalid)).toBeUndefined()
      expect(githubPull(invalid)).toBeUndefined()
    }
    for (const invalid of [url + '/files', url.replace('github.com', 'github.com.test'), url.replace('acme', '..')])
      expect(githubPull(invalid)).toBeUndefined()
  })
})

describe('pull request projections', () => {
  it('combines open PRs and existing workspace history without duplicates, retaining multiple links', () => {
    const second = { ...area, id: 'second', completed: true }
    const receipt = { freshness: 'fresh', completeness: 'complete' }
    const page: PullPage = {
      receipt, repositories: [{ id: 'r', name: 'acme/demo' }],
      items: [{ url, title: 'Current', author: 'A', number: 42, repositoryId: 'r', state: 'open', receipt,
        checks: { items: [], completeness: 'unknown' } }],
      linked: [
        { url: url.toUpperCase(), workspaceId: area.id, observation: { state: 'open', title: 'Old' } },
        { url, workspaceId: second.id },
        { url: url + '1', workspaceId: area.id, historical: true, observation: { state: 'merged' } },
        { url: url + '2', workspaceId: 'deleted', historical: true, observation: { state: 'closed' } },
      ],
    }
    expect(pullRows(page, [area, second])).toMatchObject([
      { title: 'Current', open: true, workspaces: [area, second] },
      { open: false, status: 'merged', workspaces: [area] },
    ])
    expect(pullRows(page, [])).toMatchObject([{ title: 'Current', workspaces: [] }])
  })

  it('handles Core inbox and workspace check vocabularies and incomplete coverage', () => {
    const open = { state: 'open' }
    const passed = { ...open, checks: [{ state: 'SUCCESS' }] }
    expect(pullStatus(passed).status).toBe('passed')
    expect(pullStatus(passed, 2).status).toBe('open')
    expect(pullStatus(passed, 1, true).status).toBe('open')
    expect(pullStatus({ ...passed, error: 'partial' }).status).toBe('open')
    expect(pullStatus({ ...passed, mergeState: 'DIRTY' }).status).toBe('conflict')
    expect(pullStatus({ ...open, draft: true }).status).toBe('draft')
    expect(pullStatus({ ...open, checks: [{ state: 'FAILURE' }] }).status).toBe('failed')
    expect(pullStatus({ ...open, checks: [{ state: 'passed' }, { state: 'IN_PROGRESS' }] }))
      .toEqual({ status: 'pending', ci: 'CI 1 из 2' })
    expect(pullStatus({ ...open, reviewDecision: 'REVIEW_REQUIRED' }).status).toBe('review')
  })
})
