import { useEffect, useRef, useState } from 'react'
import { LoaderCircle, Mic, Square, Volume2, X } from 'lucide-react'
import { toast } from 'sonner'
import { api, speech } from './api'
import { IconButton } from './ui'
import workletUrl from './voice-worklet.js?url&no-inline'

const seconds = 600
const sampleRate = 16000
const maxSamples = seconds * sampleRate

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

type DictationProps = { disabled: boolean; active: (on: boolean) => void; insert: (text: string) => void }
export function Dictation({ disabled, active, insert }: DictationProps) {
  const task = useRef<Capture | null>(null)
  const [mode, show] = useState<'idle' | 'starting' | 'recording' | 'transcribing'>('idle')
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
    const fail = (error: unknown) => {
      if (signal.aborted) return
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
      await context.resume()
      const { binding } = await api<{ binding: string }>('inputs/transcribe', 'GET', undefined,
        AbortSignal.any([signal, AbortSignal.timeout(15000)]))
      await context.audioWorklet.addModule(workletUrl)
      signal.throwIfAborted()
      job.stream = await navigator.mediaDevices.getUserMedia({ audio: true })
      if (signal.aborted) { release(job); return }
      const node = new AudioWorkletNode(context, 'harness-recorder', { channelCount: 1, channelCountMode: 'explicit' })
      const transcribe = async () => {
        release(job)
        show('transcribing')
        const result = await api<{ text: string }>('inputs/transcribe?binding=' + encodeURIComponent(binding),
          'POST', recording(samples), AbortSignal.any([signal, AbortSignal.timeout(320000)]))
        if (signal.aborted) return
        insert(result.text)
        cancel()
      }
      let length = 0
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
        level(prev => [...prev.slice(1), data.peak])
        if (length >= maxSamples) job.stop?.()
      }
      node.onprocessorerror = () => fail(new Error('Ошибка записи звука. Попробуйте ещё раз.'))
      job.stop = () => {
        job.stop = undefined
        clearTimeout(job.timer)
        node.port.postMessage('stop')
        job.timer = window.setTimeout(() => fail(new Error('Не удалось завершить запись.')), 2000)
      }
      for (const track of job.stream.getTracks()) track.onended = () => job.stop?.()
      job.timer = window.setTimeout(job.stop, seconds * 1000)
      context.createMediaStreamSource(job.stream).connect(node).connect(context.destination)
      show('recording')
    } catch (error) { fail(error) }
  }

  if (mode === 'idle') return <IconButton title="Диктовка" disabled={disabled} onClick={begin}><Mic /></IconButton>
  return <div role="group" aria-label="Диктовка" className="speech-tools">
    {mode === 'recording' ? <>
      <div role="status" aria-label="Идёт запись" className="speech-meter">
        {peaks.map((peak, i) => <span key={i} style={{ height: Math.min(22, 3 + peak * 70) }} className="w-0.5 rounded-full bg-current" />)}
      </div>
      <IconButton size="xs" title="Завершить диктовку" onClick={() => task.current?.stop?.()}><Square className="size-3.5 fill-current" /></IconButton>
    </> : <LoaderCircle role="status" aria-label={mode === 'starting' ? 'Подключение микрофона' : 'Распознавание речи'} className="mx-1.5 text-muted motion-safe:animate-spin" />}
    <IconButton title="Отменить диктовку" size="xs" onClick={cancel}><X /></IconButton>
  </div>
}

export function SpeakButton({ text }: { text: string }) {
  const current = useRef<Capture | null>(null)
  const [mode, show] = useState<'idle' | 'loading' | 'playing'>('idle')
  function stop() {
    current.current?.controller.abort()
    if (current.current) release(current.current)
    current.current = null
    show('idle')
  }
  useEffect(() => () => { if (current.current) stop() }, [text])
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
      const pcm = await speech(text, AbortSignal.any([signal, AbortSignal.timeout(320000)]))
      if (signal.aborted) return
      const samples = audio.createBuffer(1, pcm.length, 24000)
      const channel = samples.getChannelData(0)
      for (let i = 0; i < pcm.length; i++) channel[i] = pcm[i] / 32768
      const source = audio.createBufferSource()
      source.buffer = samples
      source.connect(audio.destination)
      source.onended = () => { if (!signal.aborted) stop() }
      source.start()
      show('playing')
    } catch (error) {
      if (!signal.aborted) {
        toast.error(error instanceof Error ? error.message : 'Не удалось озвучить ответ.')
        stop()
      }
    }
  }
  if (!text.trim() || text.length > 4000) return null
  return mode === 'idle' ? <IconButton size="xs" title="Озвучить ответ" onClick={play}><Volume2 /></IconButton> :
    <IconButton size="xs" title="Остановить озвучивание" onClick={stop}>
      {mode === 'loading' ? <LoaderCircle className="motion-safe:animate-spin" /> : <Square />}
    </IconButton>
}
