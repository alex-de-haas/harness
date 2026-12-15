import type { Metrics } from './Usage'

type Call = {
  id?: number
  legacy?: boolean
  child?: boolean
  name: string
  duration?: number | null
  signature?: string | null
  state: string
  input?: number | null
  output?: number | null
  truncated?: boolean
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

// A consistent coarse estimate for *stored text only*. Never infer billable
// tokens from context size or add tool output on top of a reported usage.
export const estimate = (bytes: number) => Math.ceil(bytes / 4)

export function describeTurns(raw: RawTurn[]) {
  const prior = new Map<string, number>()
  let sequence = 0
  return raw.map((turn, index) => {
    const number = index + 1
    let bytes = 0
    const calls = turn.calls.map(call => {
      const repeat = call.signature ? prior.get(call.signature) : undefined
      sequence++
      if (call.signature) prior.set(call.signature, sequence)
      bytes += (call.input ?? 0) + (call.output ?? 0)
      return { ...call, turn: number, sequence, repeat, tokens: call.output == null ? null : estimate(call.output) }
    })
    const reported = turn.inputTokens != null && turn.outputTokens != null
    const input = reported ? turn.inputTokens! : estimate(turn.input + bytes)
    const output = reported ? turn.outputTokens! : estimate(turn.output)
    return { ...turn, number, calls, input, output, total: input + output,
      estimated: !!turn.estimated || !reported, reported }
  })
}

export type Turn = ReturnType<typeof describeTurns>[number]
export type Row = Turn['calls'][number]
export type Order = 'turn' | 'duration' | 'output' | 'tokens'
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
