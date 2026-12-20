import { useEffect, useRef, useState } from 'react'
import { Code, Minus, Plus, Workflow } from 'lucide-react'
import type { Diagram, Request } from './mermaid.worker'
import { useTheme } from './Theme'
import { Button, cn, IconButton } from './ui'

// Share the loaded diagram modules across a batch of messages. One layout at
// a time bounds CPU use, and a stuck parser cannot block subsequent diagrams.
let worker: Worker | undefined
let idle: number | undefined
let queue = Promise.resolve()

function stopWorker() {
  worker?.terminate()
  worker = undefined
}

function draw(request: Request) {
  return new Promise<Diagram | null>(resolve => {
    window.clearTimeout(idle)
    const renderer = worker ??= new Worker(new URL('./mermaid.worker.ts', import.meta.url), { type: 'module' })
    const timeout = window.setTimeout(fail, 10000)
    function fail() {
      window.clearTimeout(timeout)
      stopWorker()
      resolve(null)
    }
    renderer.onerror = fail
    renderer.onmessage = ({ data }: MessageEvent<Diagram | null>) => {
      window.clearTimeout(timeout)
      renderer.onmessage = renderer.onerror = null
      idle = window.setTimeout(stopWorker, 30000)
      resolve(data)
    }
    renderer.postMessage(request)
  })
}

export function MermaidDiagram({ source, className }: { source: string; className?: string }) {
  const { theme } = useTheme()
  const ref = useRef<HTMLElement>(null)
  const [image, setImage] = useState<Diagram | null>()
  const [code, setCode] = useState(false)
  const [zoom, setZoom] = useState(100)

  useEffect(() => {
    let cancelled = false
    const load = () => {
      queue = queue.then(async () => {
        if (cancelled) return
        const result = await draw({ source, theme }).catch(() => null)
        if (!cancelled) setImage(result)
      })
    }
    let observer: IntersectionObserver | undefined
    if (window.IntersectionObserver && ref.current) {
      observer = new IntersectionObserver(entries => {
        if (!entries.some(entry => entry.isIntersecting)) return
        observer?.disconnect()
        load()
      }, { rootMargin: '240px' })
      observer.observe(ref.current)
    } else load()
    return () => {
      cancelled = true
      observer?.disconnect()
    }
  }, [source, theme])

  return <figure ref={ref} className={cn('@container overflow-hidden rounded-xl border bg-paper', className)}>
    <figcaption className="flex items-center gap-1 border-b bg-panel px-2 py-1 text-xs text-muted @max-[17rem]:px-1">
      <span className="mr-auto truncate px-1 font-medium">Mermaid</span>
      {image && !code && <div className="flex shrink-0 items-center">
        <IconButton title="Уменьшить" disabled={zoom <= 25} onClick={() => setZoom(zoom - 25)}><Minus /></IconButton>
        <Button size="sm" variant="ghost" title="Сбросить масштаб" className="w-14 tabular-nums @max-[17rem]:w-11"
          onClick={() => setZoom(100)}>{zoom}%</Button>
        <IconButton title="Увеличить" disabled={zoom >= 400} onClick={() => setZoom(zoom + 25)}><Plus /></IconButton>
      </div>}
      {image && <Button size="sm" variant="ghost" className="@max-[17rem]:px-1.5" onClick={() => setCode(!code)}>
        {code ? <><Workflow />Диаграмма</> : <><Code className="@max-[17rem]:hidden" />Код</>}
      </Button>}
      {!image && <span role="status" className="px-1 py-1">
        {image === null ? 'Не удалось построить диаграмму' : 'Построение…'}
      </span>}
    </figcaption>
    {image && !code ? <div className="max-h-[60dvh] overflow-auto p-3" tabIndex={0} aria-label="Просмотр диаграммы">
      <img alt="Диаграмма Mermaid" src={image.src} onError={() => setImage(null)}
        className="mx-auto" width={image.width} height={image.height}
        style={{ width: zoom + '%', maxWidth: image.width * zoom / 100 }} />
    </div> : <pre className="max-h-[60dvh] rounded-none! border-0!"><code>{source}</code></pre>}
  </figure>
}
