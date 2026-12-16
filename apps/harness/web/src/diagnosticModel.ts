import { count, type Metrics } from './Usage'

type Source = 'reported' | 'tokenizer' | 'estimated'

type Call = {
  id?: number
  legacy?: boolean
  child?: boolean
  name: string
  duration?: number | null
  exitCode?: number | null
  descriptorTokens?: number | null
  signature?: string | null
  state: string
  input?: number | null
  output?: number | null
  inputStored?: number | null
  outputStored?: number | null
  inputTokens?: number | null
  outputTokens?: number | null
  inputSource?: Source | null
  outputSource?: Source | null
  inputTruncated?: boolean
  outputTruncated?: boolean
  truncated?: boolean
  cleared?: boolean
  summary?: boolean
}

export type RawTurn = {
  id: string
  observed?: string
  input: number
  output: number
  inputTokens?: number | null
  outputTokens?: number | null
  estimated?: boolean
  partial: boolean
  state: string
  context: Metrics
  calls: Call[]
}

export const estimate = (bytes: number) => Math.ceil(bytes / 4)

export function bytes(size?: number | null) {
  if (size == null) return '—'
  const units = ['Б', 'КБ', 'МБ', 'ГБ', 'ТБ']
  let unit = 0
  while (size >= 1024 && unit < units.length - 1) { size /= 1024; unit++ }
  return count(size) + ' ' + units[unit]
}

function part(size?: number | null, stored?: number | null, tokens?: number | null, source?: Source | null, truncated?: boolean) {
  // An old excerpt can contribute to the coarse turn estimate but it cannot
  // tell us how large the original argument or result was.
  const known = tokens ?? (size == null ? null : estimate(size))
  const clipped = !!truncated
  return {
    size, stored, clipped, tokens: known,
    source: known == null ? null : tokens == null || !source ? 'estimated' as const : source,
    estimate: known ?? estimate(stored ?? 0),
  }
}
export type Part = ReturnType<typeof part>

export function describeTurns(raw: RawTurn[]) {
  const prior = new Map<string, number>()
  let sequence = 0
  return raw.map((turn, index) => {
    const number = index + 1
    let toolTokens = 0
    const calls = turn.calls.map(call => {
      const repeat = call.signature ? prior.get(call.signature) : undefined
      sequence++
      if (call.signature) prior.set(call.signature, sequence)
      const args = part(call.input, call.inputStored, call.inputTokens, call.inputSource, call.inputTruncated)
      const result = part(call.output, call.outputStored, call.outputTokens, call.outputSource, call.outputTruncated)
      toolTokens += args.estimate + result.estimate
      const unknown = (args.tokens == null && result.tokens == null) ||
        [args, result].some(part => part.tokens == null && (part.clipped || part.stored != null))
      const tokens = unknown ? null : (args.tokens ?? 0) + (result.tokens ?? 0)
      const estimated = args.source === 'estimated' || result.source === 'estimated'
      return { ...call, turn: number, sequence, repeat, args, result, tokens, estimated,
        truncated: !!call.truncated || args.clipped || result.clipped }
    })
    const reported = turn.inputTokens != null && turn.outputTokens != null
    const input = reported ? turn.inputTokens! : estimate(turn.input) + toolTokens
    const output = reported ? turn.outputTokens! : estimate(turn.output)
    return { ...turn, number, calls, input, output, total: input + output,
      estimated: !!turn.estimated || !reported, reported }
  })
}

export type Turn = ReturnType<typeof describeTurns>[number]
export type Row = Turn['calls'][number]
export type Order = 'turn' | 'duration' | 'input' | 'output' | 'tokens'
export function compareRows(a: Row, b: Row, key: Order, direction: number) {
  const x = a[key]
  const y = b[key]
  if (x == null || y == null) return Number(x == null) - Number(y == null)
  return (x - y) * direction
}
export const filters = {
  'Все': () => true,
  'Ошибки': (call: Row) => call.state === 'failed',
  'Усечения': (call: Row) => !!call.truncated,
  'Повторы': (call: Row) => !!call.repeat,
}

// Head lengths are UTF-8 bytes, not JS string indices. Do not combine the
// two retained pieces into a seemingly complete (sometimes valid) JSON value.
export function excerpt(text: string, headBytes?: number | null) {
  if (headBytes == null || headBytes < 0 || !Number.isInteger(headBytes)) return null
  const raw = new TextEncoder().encode(text)
  if (headBytes > raw.length) return null
  const decoder = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true })
  try {
    return [decoder.decode(raw.subarray(0, headBytes)), decoder.decode(raw.subarray(headBytes))]
  } catch { return null }
}

export function toolDigest(calls: Row[]) {
  const groups = new Map<string, Row[]>()
  for (const call of calls) {
    if (!groups.has(call.name)) groups.set(call.name, [])
    groups.get(call.name)!.push(call)
  }
  const known = (items: Row[]) => items.reduce((sum, item) => sum + (item.tokens ?? 0), 0)
  function totals(items: Row[]) {
    const unknown = items.filter(item => item.tokens == null).length
    const mark = items.some(item => item.tokens != null && item.estimated) ? '≈ ' : ''
    const tokens = unknown === items.length ? 'н/д' : mark + count(known(items)) + (unknown ? ' (н/д у ' + unknown + ')' : '')
    return [items.length, items.filter(filters.Ошибки).length, items.filter(filters.Усечения).length,
      items.filter(filters.Повторы).length, tokens].join(' / ')
  }
  const rows = [...groups].map(([name, items]) => ({ name, items, tokens: known(items) }))
    .sort((a, b) => b.tokens - a.tokens || b.items.length - a.items.length)
  const summary = [
    'Инструмент — вызовы / ошибки / усечения / повторы / токены аргументов и результатов',
    'Всего — ' + totals(calls),
    ...rows.slice(0, 40).map(({ name, items }) => JSON.stringify(name.slice(0, 160)) + ' — ' + totals(items)),
  ]
  if (rows.length > 40) summary.push('Показаны 40 инструментов из ' + rows.length + ' по числу известных токенов.')
  return summary
}
