import { count, type Metrics } from './Usage'

type Source = 'reported' | 'tokenizer' | 'estimated'

export type Usage = {
  extra?: Record<string, { value: number; unit: string; source: Source }>
  inputTokens?: number
  outputTokens?: number
  totalTokens?: number
  cachedInputTokens?: number
  cacheWriteInputTokens?: number
  reasoningOutputTokens?: number
  durationMs?: number
  durationNs?: number
  evalNs?: number
  loadNs?: number
  promptEvalNs?: number
  timeToFirstTokenMs?: number
  costUsd?: number
  webSearchRequests?: number
  contextWindow?: number
  maxOutputTokens?: number
  index?: number
  model?: string
  models?: Usage[]
  partial?: boolean
  source?: Source
}

type Call = {
  agent?: string
  source?: string
  originalBytes?: number | null
  bridgeBytes?: number | null
  modelBytes?: number | null
  deduplicated?: boolean
  responseTruncated?: boolean | null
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
  provider?: string | null
  model?: string | null
  totalTokens?: number | null
  usage?: Usage | null
  localInput?: number | null
  localOutput?: number | null
  partialUsage?: boolean
  requests?: number | null
  requestsTruncated?: boolean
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
  const known = tokens ?? (size == null ? null : estimate(size))
  const clipped = !!truncated
  return {
    size, stored, clipped, tokens: known,
    source: known == null ? null : tokens == null || !source ? 'estimated' as const : source,
  }
}
export type Part = ReturnType<typeof part>

export function describeTurns(raw: RawTurn[]) {
  const prior = new Map<string, number>()
  let sequence = 0
  return raw.map((turn, index) => {
    const number = index + 1
    const calls = turn.calls.map(call => {
      const repeat = call.signature ? prior.get(call.signature) : undefined
      sequence++
      if (call.signature) prior.set(call.signature, sequence)
      const args = part(call.input, call.inputStored, call.inputTokens, call.inputSource, call.inputTruncated)
      const result = part(call.output, call.outputStored, call.outputTokens, call.outputSource, call.outputTruncated)
      const unknown = (args.tokens == null && result.tokens == null) ||
        [args, result].some(part => part.tokens == null && (part.clipped || part.stored != null))
      const tokens = unknown ? null : (args.tokens ?? 0) + (result.tokens ?? 0)
      const estimated = args.source === 'estimated' || result.source === 'estimated'
      return { ...call, turn: number, sequence, repeat, args, result, tokens, estimated,
        truncated: !!call.truncated || args.clipped || result.clipped }
    })
    const fallback = turn.inputTokens == null && turn.outputTokens == null && turn.totalTokens == null
    const input = fallback ? turn.localInput ?? estimate(turn.input) : turn.inputTokens
    const output = fallback ? turn.localOutput ?? estimate(turn.output) : turn.outputTokens
    const total = turn.totalTokens ?? (input != null && output != null ? input + output : null)
    const estimated = !!turn.estimated || fallback
    const tokenized = turn.localInput != null || turn.localOutput != null || turn.usage?.source === 'tokenizer'
    return { ...turn, number, calls, input, output, total, estimated, tokenized, reported: !estimated }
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
