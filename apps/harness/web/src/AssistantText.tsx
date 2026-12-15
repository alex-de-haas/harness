import { memo, useLayoutEffect, useRef, useState } from 'react'
import Markdown from 'react-markdown'
import remarkGfm from 'remark-gfm'

const plugins = [remarkGfm]

// A history refresh should not reparse every earlier reply on each delta.
const Body = memo(function Body({ text }: { text: string }) {
  return <div className="prose">
    <Markdown remarkPlugins={plugins} skipHtml
      components={{ a: props => <a href={props.href} target="_blank" rel="noopener noreferrer">{props.children}</a>,
        img: props => <span>{props.alt}</span> }}>{text}</Markdown>
  </div>
})

// Split only a short new suffix and only at whitespace. This preserves the
// original Markdown, including indentation, and never divides a surrogate pair.
function advance(text: string, start: number, steps: number) {
  if (steps <= 1 || text.length >= 8192 || text.length - start > 768) return text
  const rest = text.slice(start)
  const words = Array.from(rest.matchAll(/\S+\s*/gu))
  const next = words[Math.ceil(words.length / steps)]
  return next ? text.slice(0, start + next.index!) : text
}

function LiveText({ text }: { text: string }) {
  // A mounted snapshot can contain the entire previous conversation turn.
  // Never replay it, even when returning to an ongoing run.
  const [visible, show] = useState(text)
  const initial = useRef(text)
  const receive = useRef<(value: string) => void>(() => {})
  useLayoutEffect(() => {
    const motion = window.matchMedia?.('(prefers-reduced-motion: reduce)')
    let shown = initial.current
    let target = shown
    let timer: number | undefined
    let steps = 0

    function flush() {
      window.clearTimeout(timer)
      timer = undefined
      shown = target
      show(shown)
    }
    function tick() {
      shown = advance(target, shown.length, steps--)
      show(shown)
      timer = shown === target ? undefined : window.setTimeout(tick, 32)
    }
    receive.current = value => {
      const replacement = !value.startsWith(target)
      target = value
      if (replacement || document.hidden || motion?.matches) return flush()
      // New arrivals join the current batch without postponing its deadline.
      // Long replies parse at most once per 96 ms instead of once per word.
      if (timer === undefined && target !== shown) {
        steps = 4
        timer = window.setTimeout(tick, target.length >= 8192 ? 96 : 32)
      }
    }
    document.addEventListener('visibilitychange', flush)
    motion?.addEventListener?.('change', flush)
    return () => {
      window.clearTimeout(timer)
      document.removeEventListener('visibilitychange', flush)
      motion?.removeEventListener?.('change', flush)
    }
  }, [])
  useLayoutEffect(() => { receive.current(text) }, [text])
  return <Body text={visible} />
}

// Switching out of live mode unmounts the buffer and paints the authoritative
// text in the same commit, including corrections and interrupted final drafts.
export const AssistantText = memo(function AssistantText({ text, streaming }: { text: string; streaming: boolean }) {
  return streaming ? <LiveText text={text} /> : <Body text={text} />
})
