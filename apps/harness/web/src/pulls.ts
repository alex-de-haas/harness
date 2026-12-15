import type { Workspace } from './workspaces'

type Check = { state: string }
type Receipt = { freshness: string; completeness: string; reason?: string }
type Observation = {
  title?: string
  state: string
  draft?: boolean
  reviewDecision?: string
  mergeState?: string
  commentCount?: number
  checks?: Check[] | null
  error?: string
}
export type InspectedPull = {
  url: string
  observation?: Observation | null
  historical?: boolean
  unavailable?: string
}
type Summary = Omit<Observation, 'checks'> & {
  url: string
  number: number
  author: string
  repositoryId: string
  checks: { items: Check[]; total?: number; completeness: string }
  receipt: Receipt
}
export type PullPage = {
  items: Summary[]
  linkedUnavailable?: boolean
  hasHistory?: boolean
  linked: (InspectedPull & { workspaceId: string })[]
  repositories: { id: string; name: string }[]
  cursor?: string
  receipt: Receipt
}
export const statuses = {
  merged: 'Объединён', closed: 'Закрыт', draft: 'Черновик', conflict: 'Конфликт',
  failed: 'Ошибка проверки', pending: 'Идут проверки', cancelled: 'Проверки отменены',
  changes: 'Нужны правки', review: 'Ждёт ревью', passed: 'Проверки пройдены',
  approved: 'Одобрен', open: 'Открыт', unknown: 'Нет данных',
}
export type PullStatus = keyof typeof statuses

// Core uses GitHub conclusions in workspace observations and normalized
// states in the inbox. Incomplete checks must never look like a green CI.
export function pullStatus(observation?: Observation | null, total?: number, incomplete = false) {
  const states = (observation?.checks ?? []).map(check => check.state.toLowerCase())
  const count = total ?? states.length
  const failed = states.some(state => ['error', 'failed', 'failure', 'timed_out', 'action_required'].includes(state))
  const cancelled = states.some(state => state === 'cancelled')
  const pending = states.some(state => ['running', 'pending', 'in_progress', 'queued', 'waiting', 'requested'].includes(state))
  const passed = states.filter(state => ['passed', 'success', 'neutral', 'skipped'].includes(state)).length
  const partial = incomplete || states.length !== count || !!observation?.error
  const green = !partial && passed > 0 && passed === count
  const ci = green ? 'CI пройден' : failed ? 'Ошибка CI' : cancelled ? 'CI отменён'
    : count ? 'CI ' + passed + ' из ' + count + (partial ? ' · неполные данные' : '')
    : partial ? 'CI неизвестен' : ''
  const state = observation?.state?.toLowerCase()
  const review = observation?.reviewDecision?.toUpperCase()
  const merge = observation?.mergeState?.toUpperCase()
  let status: PullStatus
  if (state === 'merged' || state === 'closed') status = state
  else if (state !== 'open') status = 'unknown'
  else if (merge === 'DIRTY' || merge === 'CONFLICTING' || merge === 'CONFLICT') status = 'conflict'
  else if (observation?.draft) status = 'draft'
  else if (failed) status = 'failed'
  else if (review === 'CHANGES_REQUESTED') status = 'changes'
  else if (pending) status = 'pending'
  else if (cancelled) status = 'cancelled'
  else if (review === 'REVIEW_REQUIRED') status = 'review'
  else if (review === 'APPROVED') status = 'approved'
  else if (green) status = 'passed'
  else status = 'open'
  return { status, ci: status === 'passed' || status === 'cancelled' || status === 'failed' ? '' : ci }
}

export function githubPull(url: string) {
  const match = /^https:\/\/github\.com\/([a-z0-9._-]+\/[a-z0-9._-]+)\/pull\/([1-9]\d*)\/?$/i.exec(url)
  if (!match || match[1].split('/').some(part => part === '.' || part === '..')) return
  const [, repository, number] = match
  return { href: 'https://github.com/' + repository + '/pull/' + number, repository, number: Number(number) }
}

export function inspectedPull(pull: InspectedPull) {
  const link = githubPull(pull.url)
  const data = pull.observation
  return {
    ...pullStatus(data), href: link?.href, number: link?.number, repository: link?.repository ?? '',
    author: '', comments: data?.commentCount, title: data?.title || 'Pull request',
    open: data?.state === 'open', workspaces: [] as Workspace[],
  }
}

export type PullRow = ReturnType<typeof inspectedPull>

export function pullRows(page: PullPage, areas: Workspace[]) {
  const rows = new Map<string, PullRow>()
  const repos = new Map(page.repositories.map(repo => [repo.id, repo.name]))
  const byId = new Map(areas.map(area => [area.id, area]))
  for (const item of page.items) {
    const link = githubPull(item.url)
    const key = link?.href.toLowerCase() ?? item.repositoryId + '#' + item.number
    const checks = item.checks
    rows.set(key, {
      ...pullStatus({ ...item, checks: checks.items }, checks.total, checks.completeness !== 'complete'),
      href: link?.href, title: item.title || 'Pull request', number: item.number,
      repository: link?.repository ?? repos.get(item.repositoryId) ?? item.repositoryId,
      author: item.author, comments: item.commentCount, open: item.state === 'open', workspaces: [],
    })
  }
  for (const pull of page.linked) {
    const workspace = byId.get(pull.workspaceId)
    if (!workspace) continue
    const link = githubPull(pull.url)
    const key = link?.href.toLowerCase() ?? pull.url
    const row = rows.get(key) ?? inspectedPull(pull)
    if (!row.workspaces.includes(workspace)) row.workspaces.push(workspace)
    rows.set(key, row)
  }
  return [...rows.values()].filter(row => row.open || row.workspaces.length)
}
