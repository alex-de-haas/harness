import { useEffect, useRef, useState } from 'react'
import { CircleAlert, Copy, Download, FileText, Image as ImageIcon, Maximize2, Music, Video, X } from 'lucide-react'
import { Dialog } from 'radix-ui'
import { toast } from 'sonner'
import { outputFile } from './api'
import { useAction } from './data'
import type { RunOutput } from './model'
import { cn, IconButton, Retry } from './ui'

const kinds = {
  image: { icon: ImageIcon, label: 'Изображение', preview: /^image\/(png|jpeg|webp|gif|avif)$/ },
  video: { icon: Video, label: 'Видео', preview: /^video\/(mp4|webm|ogg)$/ },
  audio: { icon: Music, label: 'Аудио', preview: /^audio\/(mpeg|mp4|ogg|webm|wav|flac|aac)$/ },
  file: { icon: FileText, label: 'Файл', preview: null },
}

function WaitingImage({ saving }: { saving: boolean }) {
  return <div role="status" className="w-full max-w-[26rem]">
    <div className="aurora aspect-[4/3] rounded-2xl" aria-hidden />
    <span className="mt-2 flex items-center gap-2 text-sm text-muted">
      <ImageIcon />{saving ? 'Сохраняю изображение…' : 'Создаю изображение…'}
    </span>
  </div>
}

async function asPng(image: HTMLImageElement, file: Blob) {
  if (file.type === 'image/png') return file
  if (image.naturalWidth * image.naturalHeight > 16_777_216)
    throw new Error('Изображение слишком большое для копирования. Скачайте файл.')
  const canvas = document.createElement('canvas')
  canvas.width = image.naturalWidth
  canvas.height = image.naturalHeight
  const context = canvas.getContext('2d')
  if (!context) throw new Error('Копирование недоступно.')
  context.drawImage(image, 0, 0)
  return new Promise<Blob>((resolve, reject) => canvas.toBlob(blob =>
    blob ? resolve(blob) : reject(new Error('Не удалось скопировать изображение.')), 'image/png'))
}

function Picture({ src, name, file, reveal, fail }: {
  src: string; name: string; file: Blob; reveal: boolean; fail: () => void
}) {
  const image = useRef<HTMLImageElement>(null)
  const [decoded, ready] = useState(false)
  const { busy, run } = useAction()
  function copy() {
    void run(async () => {
      if (!image.current || !navigator.clipboard?.write || typeof ClipboardItem === 'undefined')
        throw new Error('Браузер не поддерживает копирование изображений.')
      await navigator.clipboard.write([new ClipboardItem({ 'image/png': asPng(image.current, file) })])
        .catch(() => { throw new Error('Нет доступа к буферу обмена. Скачайте изображение.') })
      toast.success('Изображение скопировано')
    })
  }
  return <Dialog.Root>
    {!decoded && (reveal ? <WaitingImage saving /> : <div className="aspect-[4/3] rounded-2xl bg-panel" />)}
    <div className={cn('group relative w-fit max-w-full min-w-[min(100%,9rem)]', !decoded && 'hidden', reveal && decoded && 'output-reveal')}>
      <Dialog.Trigger className="block min-h-12 w-full rounded-2xl cursor-zoom-in" aria-label="Увеличить изображение">
        <img ref={image} alt={name} src={src} className="mx-auto max-h-[55dvh] rounded-2xl object-contain"
          onLoad={event => { void event.currentTarget.decode().then(() => ready(true), fail) }} onError={fail} />
        <Maximize2 className="image-actions absolute top-2 left-2 size-8 rounded-lg bg-paper/95 p-2 shadow" />
      </Dialog.Trigger>
      <div className="image-actions absolute top-2 right-2 flex gap-1">
        <IconButton title="Скопировать изображение" variant="outline" onClick={copy} disabled={busy}><Copy /></IconButton>
        <a href={src} download={name} aria-label="Скачать изображение" title="Скачать изображение"
          className="grid size-8 place-items-center rounded-lg border bg-paper hover:bg-soft"><Download /></a>
      </div>
    </div>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-30 bg-slate-950/85 backdrop-blur-sm" />
      <Dialog.Content className="fixed top-1/2 left-1/2 z-40 w-fit max-w-[94vw] -translate-1/2 -translate-y-1/2"
        aria-describedby={undefined}>
        <Dialog.Title className="sr-only">{name}</Dialog.Title>
        <img alt={name} src={src} className="max-h-[82dvh] max-w-[94vw] object-contain" />
        <div className="mt-2 flex items-center gap-2 text-white">
          <span className="min-w-0 flex-1 truncate text-sm">{name}</span>
          <a href={src} download={name} aria-label="Скачать изображение" title="Скачать изображение"
            className="grid size-8 place-items-center rounded-lg hover:bg-white/15"><Download /></a>
          <Dialog.Close asChild><IconButton title="Закрыть" className="text-white"><X /></IconButton></Dialog.Close>
        </div>
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>
}

function Ready({ chatId, output, reveal }: { chatId: string; output: RunOutput; reveal: boolean }) {
  const target = useRef<HTMLElement>(null)
  const { icon: Icon, label, preview } = kinds[output.kind]
  const name = output.name || label
  const mime = output.mimeType?.toLowerCase()
  const inline = !!mime && !!preview?.test(mime)
  const [media, setMedia] = useState<{ file: Blob; src: string }>()
  const [broken, setBroken] = useState(false)
  const [error, setError] = useState<Error>()
  const [revision, retry] = useState(0)
  const { busy, run } = useAction()
  const transfer = useRef<AbortController | null>(null)

  // The parent keys this component by output identity and metadata. Polls
  // create new JS objects, but must not restart a download or a media player.
  useEffect(() => {
    const controller = new AbortController()
    transfer.current = controller
    let src: string | undefined
    const load = () => {
      void outputFile(chatId, output, controller.signal).then(blob => {
        if (controller.signal.aborted) return
        const file = blob.slice(0, blob.size, mime)
        src = URL.createObjectURL(file)
        setMedia({ file, src })
      }).catch(reason => {
        if (!controller.signal.aborted) setError(reason)
      })
    }
    let observer: IntersectionObserver | undefined
    if (inline && target.current) {
      if (window.IntersectionObserver) {
        observer = new IntersectionObserver(entries => {
          if (!entries.some(entry => entry.isIntersecting)) return
          observer?.disconnect()
          load()
        }, { rootMargin: '240px' })
        observer.observe(target.current)
      } else load()
    }
    return () => {
      controller.abort()
      observer?.disconnect()
      if (src) URL.revokeObjectURL(src)
    }
  }, [revision])

  function download() {
    void run(async () => {
      const signal = transfer.current?.signal
      if (!signal) return
      const file = media?.file ?? await outputFile(chatId, output, signal).catch(error => {
        if (!signal.aborted) throw error
      })
      if (!file || signal.aborted) return
      const link = document.createElement('a')
      link.href = URL.createObjectURL(file)
      link.download = name
      link.click()
      setTimeout(() => URL.revokeObjectURL(link.href), 1000)
    })
  }
  const fail = () => setBroken(true)
  return <figure ref={target} className="w-full max-w-[26rem]">
    {error ? <Retry error={error} refresh={() => { setError(undefined); retry(n => n + 1) }} />
      : inline && !broken && output.kind === 'image' ? (
        media ? <Picture {...media} name={name} reveal={reveal} fail={fail} /> :
          reveal ? <WaitingImage saving /> : <div className="aspect-[4/3] rounded-2xl bg-panel" />
      ) : <div className="space-y-2 rounded-xl border bg-panel p-3">
        <figcaption className="flex items-center gap-2 text-sm">
          <Icon className="text-muted" />
          <span className="min-w-0 flex-1 truncate font-medium" title={name}>{name}</span>
          {output.sizeBytes != null && <span className="text-xs text-muted">
            {Math.ceil(output.sizeBytes / 1024).toLocaleString('ru')} КБ
          </span>}
          <IconButton title="Скачать файл" onClick={download} disabled={busy || (inline && !media)}><Download /></IconButton>
        </figcaption>
        {broken && <p className="text-xs text-muted">Предпросмотр недоступен. Можно скачать файл.</p>}
        {!broken && media && output.kind === 'audio' &&
          <audio aria-label={name} controls preload="metadata" src={media.src} onError={fail} className="w-full" />}
        {!broken && media && output.kind === 'video' &&
          <video aria-label={name} controls playsInline preload="metadata" src={media.src} onError={fail} className="max-h-[55dvh] w-full rounded-lg" />}
      </div>}
  </figure>
}

export function Output({ output, chatId }: { output: RunOutput; chatId: string }) {
  const { kind, id, url, mimeType, sizeBytes, state } = output
  const [reveal] = useState(state === 'generating' || state === 'saving')
  if (state === 'ready') return <Ready key={JSON.stringify([chatId, id, url, kind, mimeType, sizeBytes])}
    output={output} chatId={chatId} reveal={reveal} />
  if (state === 'generating' || state === 'saving') {
    if (kind === 'image') return <WaitingImage saving={state === 'saving'} />
    return <p role="status" className="text-sm text-muted">{state === 'saving' ? 'Сохраняю файл…' : 'Создаю файл…'}</p>
  }
  return <p role="status" className={cn('flex items-center gap-2 text-sm text-muted', state === 'failed' && 'text-danger')}>
    <CircleAlert />{state === 'cancelled' ? 'Генерация отменена' : state === 'expired' ? 'Файл больше недоступен' :
      kind === 'image' ? 'Не удалось создать изображение' : 'Не удалось получить файл'}
  </p>
}
