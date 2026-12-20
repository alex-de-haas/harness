import { useId, useLayoutEffect, useRef, useState, type ComponentProps } from 'react'
import { ChevronDown, ChevronUp } from 'lucide-react'
import { UserText } from './MessageText'

const previewLines = 5

// Markdown paragraphs, lists and code blocks have different spacing. Count
// rendered lines, grouping inline fragments that share a line.
function previewHeight(body: HTMLElement) {
  const bounds = body.getBoundingClientRect()
  const limit = previewLines * parseFloat(getComputedStyle(body).lineHeight)
  if (!Number.isFinite(limit) || bounds.height <= limit) return
  // Dictation often produces one long paragraph. Avoid building a rectangle
  // for every wrapped line when the line height is uniform.
  if (body.firstElementChild?.matches('p:only-child') && !body.firstElementChild.childElementCount) return limit
  const walker = document.createTreeWalker(body, NodeFilter.SHOW_TEXT)
  const range = document.createRange()
  let lines = 0
  let bottom = bounds.top
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    // Keep a diagram and its controls together as one block in the preview.
    const diagram = node.parentElement?.closest('figure')
    if (!diagram) range.selectNodeContents(node)
    for (const rect of diagram ? [diagram.getBoundingClientRect()] : range.getClientRects()) {
      if (rect.height && rect.top + rect.height / 2 > bottom) {
        if (++lines > previewLines) return Math.round((bottom + rect.top) / 2 - bounds.top)
      }
      bottom = Math.max(bottom, rect.bottom)
    }
  }
}

export function PromptPreview({ text, appIds, onToggle, className }: ComponentProps<typeof UserText> & {
  onToggle: () => void; className?: string
}) {
  const id = useId()
  const content = useRef<HTMLDivElement>(null)
  const preview = useRef<HTMLDivElement>(null)
  const [height, setHeight] = useState<number>()
  const [expanded, setExpanded] = useState(false)
  const wasExpanded = useRef(false)

  useLayoutEffect(() => {
    const body = content.current
    if (!body) return
    const measure = () => {
      const limit = previewHeight(body)
      setHeight(limit)
      // Clipping alone leaves offscreen links and diagram controls in the tab order.
      const bottom = limit === undefined || expanded ? Infinity : body.getBoundingClientRect().top + limit
      for (const item of body.querySelectorAll<HTMLElement>('a, figure')) {
        item.inert = item.getBoundingClientRect().top >= bottom
      }
    }
    measure()
    if (!window.ResizeObserver) return
    // Observe the full content even when the visible part stays five lines tall.
    const observer = new ResizeObserver(measure)
    observer.observe(body)
    return () => observer.disconnect()
  }, [text, appIds, expanded])

  useLayoutEffect(() => {
    if (wasExpanded.current === expanded) return
    wasExpanded.current = expanded
    if (!expanded) preview.current?.scrollIntoView({ block: 'nearest' })
    onToggle()
  }, [expanded, onToggle])

  return <div ref={preview} className={className}>
    <div id={id} className="overflow-clip" style={{ maxHeight: expanded ? undefined : height }}>
      <div ref={content} className="prompt-text flow-root"><UserText text={text} appIds={appIds} /></div>
    </div>
    {height !== undefined && <button type="button" aria-expanded={expanded} aria-controls={id}
      className="mt-1.5 flex items-center gap-1 text-[13px] font-medium text-link hover:underline"
      onClick={() => setExpanded(!expanded)}>
      {expanded ? 'Свернуть' : 'Показать полностью'}
      {expanded ? <ChevronUp aria-hidden /> : <ChevronDown aria-hidden />}
    </button>}
  </div>
}
