export type ProgressStep = {
  id: string
  title: string
  phase?: string | null
  status: 'pending' | 'in_progress' | 'completed' | 'skipped' | 'waiting_for_input' | 'blocked'
  result?: string | null
  nextAction?: string | null
  actor?: {
    appId?: string | null
    sessionId?: string | null
    label?: string | null
    chatId?: string
    chatTitle?: string
  } | null
  updatedAt?: string | null
}

export type WorkspaceProgress = {
  goal: string
  steps: ProgressStep[]
  updatedAt: string
  completedAt?: string | null
  summary?: string | null
}

export type ProgressSnapshot = {
  workspaceId?: string
  allocation?: string
  revision?: number
  progress: WorkspaceProgress | null
}

export function progressCounts(steps: ProgressStep[]) {
  const count = (status: ProgressStep['status']) => steps.filter(step => step.status === status).length
  const completed = count('completed')
  const skipped = count('skipped')
  const finished = completed + skipped
  return {
    completed, skipped, finished, total: steps.length, remaining: steps.length - finished,
    active: count('in_progress'), blocked: count('blocked'), waiting: count('waiting_for_input'),
  }
}

// A phase can recur later in the plan. Preserve Core's order, including ungrouped steps.
export function progressGroups(steps: ProgressStep[]) {
  const groups: { phase: string; steps: ProgressStep[] }[] = []
  for (const step of steps) {
    const phase = step.phase || ''
    const last = groups.at(-1)
    if (last && last.phase === phase) last.steps.push(step)
    else groups.push({ phase, steps: [step] })
  }
  return groups
}
