import type { FileEdit, Lines, Message } from './model'

export function duration(ms: number, summary = false) {
  return ms < 1000 ? ms + ' мс' : (ms / 1000).toLocaleString('ru', { maximumFractionDigits: summary ? 1 : 2 }) + ' с'
}

function isEdit(item: Message) {
  return !!item.fileChanges || /^(FileChange|Edit|MultiEdit|Write|NotebookEdit|edit_file|write_file)$/.test(item.text)
}

export function describeCall(item: Message) {
  const name = item.text || 'Инструмент'
  if (isEdit(item)) {
    const { files = [], fileCount = 0 } = item.fileChanges ?? {}
    const parts = files.map(file => file.path.split('/'))
    const paths = parts.map(segments => segments.slice(0, -1).join('/'))
    const source = paths.every(path => path === paths[0]) ? paths[0] : ''
    const label = parts.slice(0, 2).map(p => p.at(-1) || 'Файл').join(' и ')
    return { kind: 'file', title: 'Изменение файла', source,
      label: fileCount > 2 ? (parts[0]?.at(-1) || 'Файл') + ' и ещё ' + (fileCount - 1) : label || name } as const
  }
  if (name === 'Command' || name === 'Bash') {
    return { kind: 'command', title: 'Командная строка', label: item.commandLabel || name, source: '' } as const
  }
  const mcp = /^mcp_(?:[a-f0-9]{16}|_(.+?))__(.+)$/.exec(name)
  const source = item.toolSource || mcp?.[1]
  return { kind: 'tool', title: mcp ? 'Инструмент MCP' : 'Инструмент',
    label: mcp?.[2] || name, source: source === 'core' ? 'Core' : source } as const
}

export function summarize(group: Message[]) {
  let ms = 0, errors = 0, running = false, partial = false
  let lines: Lines | undefined
  for (const item of group) {
    ms += item.durationMs ?? 0
    if (item.state === 'running') running = true
    if (item.failed || item.state === 'failed' || item.state === 'cancelled') errors++
    if (!isEdit(item) || item.failed || (item.state !== 'completed' && item.state !== 'succeeded')) continue
    const changes = item.fileChanges
    if (!changes?.lines || changes.partial) partial = true
    if (changes?.lines) {
      lines ??= { additions: 0, deletions: 0 }
      lines.additions += changes.lines.additions
      lines.deletions += changes.lines.deletions
    }
  }
  return { ms, errors, running, lines, partial }
}

export function parseInput(raw?: string | null): unknown {
  if (!raw) return null
  try { return JSON.parse(raw) } catch { return null }
}

export function commandText(input: unknown) {
  if (input && typeof input === 'object' && 'command' in input && typeof input.command === 'string') return input.command
}

export function fileInput(input: unknown, index: number) {
  if (!input || typeof input !== 'object' || !('changes' in input) || !Array.isArray(input.changes)) return
  const change = input.changes[index]
  if (!change || typeof change !== 'object') return
  const raw = change.diff ?? change.unified_diff
  return { path: typeof change.path === 'string' ? change.path : undefined, diff: typeof raw === 'string' ? raw : undefined }
}

// Keep a short excerpt in the row. Headers are not changed lines.
export function patchExcerpt(kind: FileEdit['kind'], diff?: string) {
  if (!diff) return []
  if (kind === 'add' || kind === 'delete') {
    const lines = diff.split('\n')
    if (!lines.at(-1)) lines.pop()
    return lines.slice(0, 8).map(line => (kind === 'add' ? '+' : '-') + line)
  }
  const lines: string[] = []
  let hunk = false
  for (const line of diff.split('\n')) {
    if (line.startsWith('@@ ')) hunk = true
    else if (hunk && /^[+-]/.test(line)) lines.push(line)
    if (lines.length === 8) break
  }
  return lines
}
