import { createContext, type ReactNode, type RefObject, useContext, useEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import { LoaderCircle, Mic, Pause, Play, Square, Volume2, X } from 'lucide-react'
import { toast } from 'sonner'
import { api, speech } from './api'
import { IconButton } from './ui'
import workletUrl from './voice-worklet.js?url&no-inline'

const seconds = 600
const sampleRate = 16000
const maxSamples = seconds * sampleRate
// A noise gate can supply continuous digital silence on a working microphone.
const quietSamples = sampleRate * 1.5

export function recording(samples: Int16Array[]) {
  const size = Math.min(maxSamples, samples.reduce((sum, p) => sum + p.length, 0)) * 2
  if (!size) throw new Error('В записи нет звука. Проверьте микрофон.')
  const data = new ArrayBuffer(size + 44)
  const view = new DataView(data)
  view.setUint32(0, 0x52494646) // RIFF
  view.setUint32(4, size + 36, true)
  view.setUint32(8, 0x57415645) // WAVE
  view.setUint32(12, 0x666d7420) // fmt
  view.setUint32(16, 16, true)
  view.setUint16(20, 1, true)
  view.setUint16(22, 1, true)
  view.setUint32(24, sampleRate, true)
  view.setUint32(28, sampleRate * 2, true)
  view.setUint16(32, 2, true)
  view.setUint16(34, 16, true)
  view.setUint32(36, 0x64617461) // data
  view.setUint32(40, size, true)
  const pcm = new Int16Array(data, 44)
  let offset = 0
  for (const part of samples) {
    pcm.set(part.subarray(0, pcm.length - offset), offset)
    offset = Math.min(offset + part.length, pcm.length)
  }
  return new Blob([data], { type: 'audio/wav' })
}

type Capture = {
  controller: AbortController
  context?: AudioContext
  stream?: MediaStream
  stop?: () => void
  timer?: number
}

function release(job: Capture) {
  clearTimeout(job.timer)
  for (const track of job.stream?.getTracks() ?? []) {
    track.onended = null
    track.stop()
  }
  if (job.context) void job.context.close().catch(() => undefined)
  job.context = undefined
}

type DictationProps = {
  target: RefObject<HTMLTextAreaElement | HTMLInputElement | null>
  disabled?: boolean
  active: (on: boolean) => void
  insert: (text: string, start: number, end: number) => void
}
export function Dictation({ target, disabled, active, insert }: DictationProps) {
  const task = useRef<Capture | null>(null)
  const [mode, show] = useState<'idle' | 'starting' | 'quiet' | 'recording' | 'transcribing'>('idle')
  const [peaks, level] = useState<number[]>([])
  useEffect(() => () => {
    const job = task.current
    if (!job) return
    task.current = null
    job.controller.abort()
    release(job)
  }, [])

  function cancel() {
    const job = task.current
    task.current = null
    if (job) {
      job.controller.abort()
      release(job)
    }
    show('idle')
    active(false)
  }

  async function begin() {
    if (task.current || disabled) return
    if (!navigator.mediaDevices?.getUserMedia || !window.AudioWorkletNode) {
      toast.error('Браузер не поддерживает запись. Откройте Harness по HTTPS и разрешите доступ к микрофону.')
      return
    }
    const job: Capture = { controller: new AbortController() }
    task.current = job
    const signal = job.controller.signal
    const samples: Int16Array[] = []
    const started = performance.now()
    const timing: Record<string, number> = {}
    const elapsed = () => Math.round(performance.now() - started)
    let ready = false
    const fail = (error: unknown) => {
      if (signal.aborted) return
      if (!ready) console.debug('[Harness] Dictation startup (ms)', { ...timing, failed: elapsed() })
      cancel()
      toast.error(error instanceof DOMException ? 'Не удалось записать звук. Проверьте доступ к микрофону.' :
        error instanceof Error ? error.message : 'Не удалось распознать речь.')
    }
    try {
      show('starting')
      active(true)
      level(Array(8).fill(0))
      window.dispatchEvent(new Event('harness:stop-playback'))
      const context = job.context = new AudioContext({ sampleRate })
      let binding = ''
      const noInput = () => fail(new Error('Нет данных с микрофона. Проверьте микрофон и повторите попытку.'))
      const watchInput = () => {
        // Time only the device startup, not the permission prompt or the network.
        if (job.stream && binding && !signal.aborted) job.timer = window.setTimeout(noInput, 8000)
      }
      const openMicrophone = async () => {
        const stream = await navigator.mediaDevices.getUserMedia({ audio: true })
        job.stream = stream
        // The permission prompt can outlive cancellation or a failed parallel request.
        if (signal.aborted) { release(job); return }
        timing.stream = elapsed()
        const [track] = stream.getAudioTracks()
        if (!track || track.readyState === 'ended') { noInput(); return }
        track.onended = () => ready ? job.stop?.() : noInput()
        watchInput()
        return { stream, track }
      }

      // Start capture in the click gesture. Buffer audio even if the binding is still in flight.
      const loadBinding = async () => {
        const result = await api<{ binding: string }>('inputs/transcribe', 'GET', undefined,
          AbortSignal.any([signal, AbortSignal.timeout(15000)]))
        if (!result.binding) throw new Error('Проверьте подключение в настройках голоса.')
        binding = result.binding
        timing.binding = elapsed()
        watchInput()
      }
      const connection = loadBinding().catch(fail)
      const [mic] = await Promise.all([openMicrophone(), context.resume(), context.audioWorklet.addModule(workletUrl)])
      if (!mic || signal.aborted) return
      const { track, stream } = mic
      const node = new AudioWorkletNode(context, 'harness-recorder', { channelCount: 1, channelCountMode: 'explicit' })
      const transcribe = async () => {
        release(job)
        show('transcribing')
        const result = await api<{ text: string }>('inputs/transcribe?binding=' + encodeURIComponent(binding),
          'POST', recording(samples), AbortSignal.any([signal, AbortSignal.timeout(320000)]))
        if (signal.aborted) return
        const field = target.current
        if (field && result.text.trim()) {
          const { value } = field
          const start = field.selectionStart ?? value.length
          const end = field.selectionEnd ?? start
          const prefix = /\S$/.test(value.slice(0, start)) ? ' ' : ''
          const suffix = /^\S/.test(value.slice(end)) ? ' ' : ''
          insert(prefix + result.text + suffix, start, end)
        }
        cancel()
      }
      let length = 0
      let liveSamples = 0
      let hasSignal = false
      const checkInput = (count = 0, peak = 0) => {
        if (!job.stop || signal.aborted) return
        if (track.readyState !== 'live' || !track.enabled || track.muted || context.state !== 'running') {
          liveSamples = 0
          hasSignal = false
          return
        }
        liveSamples += count
        if (peak > 0) {
          timing.firstSignal ??= elapsed()
          hasSignal = true
        }
        // A live track can still produce startup zeros. Never infer flow from a timer alone.
        if (!binding || (!hasSignal && (ready || liveSamples < quietSamples))) return
        if (!ready) {
          clearTimeout(job.timer)
          ready = true
          timing.ready = elapsed()
          job.timer = window.setTimeout(job.stop, seconds * 1000)
        }
        console.debug('[Harness] Dictation startup (ms)', { ...timing })
        show(hasSignal ? 'recording' : 'quiet')
      }
      node.port.onmessage = ({ data }: MessageEvent<{ samples: Int16Array; done?: boolean; peak: number }>) => {
        if (signal.aborted) return
        if (length < maxSamples) samples.push(data.samples)
        length += data.samples.length
        if (data.done) {
          node.disconnect()
          node.port.close()
          void transcribe().catch(fail)
          return
        }
        if (!data.samples.length) return
        timing.firstBlock ??= elapsed()
        if (!ready || !hasSignal) checkInput(data.samples.length, data.peak)
        if (hasSignal) level(prev => [...prev.slice(1), data.peak])
        if (length >= maxSamples) job.stop?.()
      }
      node.onprocessorerror = () => fail(new Error('Ошибка записи звука. Попробуйте ещё раз.'))
      job.stop = () => {
        job.stop = undefined
        clearTimeout(job.timer)
        node.port.postMessage('stop')
        job.timer = window.setTimeout(() => fail(new Error('Не удалось завершить запись.')), 2000)
      }
      context.createMediaStreamSource(stream).connect(node).connect(context.destination)
      timing.connected = elapsed()
      await connection
      if (!ready) checkInput()
    } catch (error) { fail(error) }
  }

  if (mode === 'idle') return <IconButton title="Диктовка" disabled={disabled} onClick={begin}><Mic /></IconButton>
  return <div role="group" aria-label="Диктовка" className="speech-tools">
    {mode === 'recording' || mode === 'quiet' ? <>
      {mode === 'quiet'
        ? <span role="status" aria-label="Микрофон подключён, пока тихо" className="text-xs text-muted">Тихо</span>
        : <div role="status" aria-label="Идёт запись" className="speech-meter">
          {peaks.map((peak, i) => <span key={i} style={{ height: Math.min(22, 3 + peak * 70) }} className="w-0.5 rounded-full bg-current" />)}
        </div>}
      <IconButton size="xs" title="Завершить диктовку" onClick={() => task.current?.stop?.()}><Square className="size-3.5 fill-current" /></IconButton>
    </> : <LoaderCircle role="status" aria-label={mode === 'starting' ? 'Подключение микрофона' : 'Распознавание речи'} className="mx-1.5 text-muted motion-safe:animate-spin" />}
    <IconButton title="Отменить диктовку" size="xs" onClick={cancel}><X /></IconButton>
  </div>
}

// The speech endpoint counts UTF-16 units per request. Prefer a sentence
// or line break, then a word boundary. Even an unbroken token may span requests.
export function* speechChunks(text: string, limit = 4000) {
  if (!Number.isInteger(limit) || limit < 1 || limit > 4000) throw new Error('Недопустимый лимит озвучивания.')
  let start = 0
  while (start < text.length) {
    let end = Math.min(start + limit, text.length)
    if (end < text.length) {
      let split = 0
      for (let i = end; i > start; i--) {
        if (!/\s/.test(text[i])) continue
        split ||= i
        if (text[i] === '\n' || /[.!?…]/.test(text[i - 1])) {
          split = i
          break
        }
      }
      if (split) end = split
      else if (/[\uD800-\uDBFF]/.test(text[end - 1])) end--
      if (end === start) throw new Error('Лимит провайдера слишком мал для озвучивания этого символа.')
    }
    const part = text.slice(start, end)
    if (part.trim()) yield part
    start = end
  }
}

// The message owns playback and cancels it on unmount. Its controls stay
// outside the scrolling transcript, including in read-only conversations.
const PlayerSlot = createContext<HTMLDivElement | null>(null)

export function Playback({ children }: { children: ReactNode }) {
  const [slot, mount] = useState<HTMLDivElement | null>(null)
  return <PlayerSlot.Provider value={slot}>
    {children}
    <div ref={mount} className="column shrink-0 empty:hidden" />
  </PlayerSlot.Provider>
}

function Levels({ meter, paused }: { meter: AnalyserNode; paused: boolean }) {
  const [bars, draw] = useState([6, 12, 8, 17, 13, 7, 11, 5])
  useEffect(() => {
    if (paused || window.matchMedia('(prefers-reduced-motion: reduce)').matches) return
    const bins = new Uint8Array(meter.frequencyBinCount)
    const timer = window.setInterval(() => {
      meter.getByteFrequencyData(bins)
      draw(Array.from({ length: 8 }, (_, i) => 3 + Math.max(bins[2 * i], bins[2 * i + 1]) / 15))
    }, 80)
    return () => clearInterval(timer)
  }, [meter, paused])
  return <span aria-hidden className="flex h-6 w-8 items-center justify-center gap-0.5">
    {bars.map((height, i) => <span key={i} style={{ height }} className="w-0.5 rounded-full bg-current" />)}
  </span>
}

type PlaybackMode = 'idle' | 'loading' | 'playing' | 'paused'

export function SpeakButton({ text }: { text: string }) {
  const slot = useContext(PlayerSlot)
  const current = useRef<Capture | null>(null)
  const [mode, show] = useState<PlaybackMode>('idle')
  const [meter, setMeter] = useState<AnalyserNode>()
  function stop() {
    current.current?.controller.abort()
    if (current.current) release(current.current)
    current.current = null
    setMeter(undefined)
    show('idle')
  }
  useEffect(() => () => { if (current.current) stop() }, [text])
  async function toggle() {
    const job = current.current
    const audio = job?.context
    if (!job || !audio) return
    try {
      if (mode === 'paused') await audio.resume()
      else await audio.suspend()
    } catch {
      if (current.current === job) {
        stop()
        toast.error('Не удалось изменить состояние воспроизведения.')
      }
    }
  }
  async function play() {
    window.dispatchEvent(new Event('harness:stop-playback'))
    const job: Capture = { controller: new AbortController() }
    current.current = job
    const { signal } = job.controller
    try {
      window.addEventListener('harness:stop-playback', stop, { signal })
      show('loading')
      const audio = job.context = new AudioContext()
      await audio.resume()
      if (signal.aborted) return
      const analyser = audio.createAnalyser()
      analyser.fftSize = 256
      analyser.connect(audio.destination)
      setMeter(analyser)
      audio.onstatechange = () => {
        if (!signal.aborted) show(prev => prev === 'loading' ? prev : audio.state === 'running' ? 'playing' : 'paused')
      }
      const { binding, maxCharacters } = await api<{ binding: string; maxCharacters: number }>(
        'inputs/speech', 'GET', undefined, AbortSignal.any([signal, AbortSignal.timeout(15000)]))
      if (!binding) throw new Error('Проверьте подключение в настройках голоса.')
      for (const part of speechChunks(text, maxCharacters)) {
        if (signal.aborted) return
        show('loading')
        const pcm = await speech(part, binding, AbortSignal.any([signal, AbortSignal.timeout(320000)]))
        if (signal.aborted) return
        const samples = audio.createBuffer(1, pcm.length, 24000)
        const channel = samples.getChannelData(0)
        for (let i = 0; i < pcm.length; i++) channel[i] = pcm[i] / 32768
        const source = audio.createBufferSource()
        source.buffer = samples
        source.connect(analyser)
        await new Promise<void>(resolve => {
          const done = () => {
            source.disconnect()
            signal.removeEventListener('abort', done)
            resolve()
          }
          signal.addEventListener('abort', done)
          source.onended = done
          source.start()
          show(audio.state === 'running' ? 'playing' : 'paused')
        })
      }
      if (!signal.aborted) stop()
    } catch (error) {
      if (!signal.aborted) {
        toast.error(error instanceof Error ? error.message : 'Не удалось озвучить ответ.')
        stop()
      }
    }
  }
  if (!text.trim()) return null
  if (mode === 'idle') return <IconButton size="xs" title="Озвучить ответ" onClick={play}><Volume2 /></IconButton>
  const paused = mode === 'paused'
  const loading = mode === 'loading'
  return <>
    <IconButton size="xs" title="Остановить озвучивание ответа" onClick={stop}><Square /></IconButton>
    {slot && createPortal(<div role="group" aria-label="Озвучивание ответа"
      className="mb-1 flex items-center gap-2 rounded-xl border bg-panel py-1 pr-1.5 pl-3 text-[13px] text-nav">
      <span className={paused ? 'text-muted' : 'text-active'}>
        {loading || !meter ? <LoaderCircle className="mx-2 motion-safe:animate-spin" /> :
          <Levels meter={meter} paused={paused} />}
      </span>
      <span role="status" className="min-w-0 flex-1 truncate font-medium">
        {loading ? 'Подготовка аудио…' : paused ? 'На паузе' : 'Озвучивание ответа'}
      </span>
      <IconButton title={paused ? 'Продолжить озвучивание' : 'Приостановить озвучивание'}
        onClick={toggle} disabled={loading}>{paused ? <Play /> : <Pause />}</IconButton>
      <IconButton title="Остановить озвучивание" onClick={stop}><Square className="size-3.5 fill-current" /></IconButton>
    </div>, slot)}
  </>
}
