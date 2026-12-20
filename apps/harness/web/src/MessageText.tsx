import { memo, useContext } from 'react'
import type { Element, ElementContent, Root, RootContent } from 'hast'
import { Check } from 'lucide-react'
import Markdown, { type Components } from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { MermaidDiagram } from './MermaidDiagram'
import { AppIcon, Directory, type Appearance } from './ui'

const plugins = [remarkGfm]
// Markdown accepts an unfinished fence. Keep live code readable until the
// provider finishes the message instead of rendering every partial graph.
const liveComponents: Components = {
  a: ({ href, children }) => <a href={href} target="_blank" rel="noopener noreferrer">{children}</a>,
  img: ({ alt }) => <span>{alt}</span>,
}

const components: Components = {
  ...liveComponents,
  pre: ({ node, children }) => {
    const code = node?.children[0]
    if (code?.type === 'element' && code.tagName === 'code' &&
      String(code.properties.className).toLowerCase() === 'language-mermaid') {
      const source = code.children[0]
      if (source?.type === 'text') return <MermaidDiagram key={source.value} source={source.value} />
    }
    return <pre>{children}</pre>
  },
}

// A history refresh should not reparse every earlier reply on each delta.
export const ReplyBody = memo(function ReplyBody({ text, streaming }: { text: string; streaming?: boolean }) {
  return <div className="prose">
    <Markdown remarkPlugins={plugins} components={streaming ? liveComponents : components} skipHtml>{text}</Markdown>
  </div>
})

function AppMention({ id, attached }: { id: string; attached: boolean }) {
  const name = useContext(Directory)?.apps?.[id]?.name || id
  const title = id + (attached ? ' · Добавлено в контекст' : ' · Упоминание')
  return <span className="app-mention" data-attached={attached} title={title} aria-description={title}>
    <AppIcon appId={id} className="size-4 rounded-[4px]" />
    <span className="truncate">{name}</span>
    {attached && <Check className="size-3 stroke-[2.5]" aria-hidden />}
  </span>
}

// Match complete IDs only. Avoid substrings of emails, paths and longer IDs.
const reference = /(?<![\p{L}\p{M}\p{N}_.@/\\-])@?[a-zA-Z0-9][a-zA-Z0-9._-]{0,127}(?![\p{L}\p{M}\p{N}_.@/\\-])/gu

function badge(id: string, attached: boolean): Element {
  return { type: 'element', tagName: 'span', properties: { dataAppId: id, dataAttached: attached }, children: [] }
}

const promptComponents: Components = {
  ...components,
  span: ({ node, children }) => {
    const id = node?.properties.dataAppId
    return typeof id === 'string'
      ? <AppMention id={id} attached={node?.properties.dataAttached === true} />
      : <span>{children}</span>
  },
}

function visible(node: RootContent): boolean {
  if (node.type === 'text' || node.type === 'raw') return !!node.value.trim()
  if (node.type !== 'element') return false
  if (node.tagName === 'img') return !!node.properties.alt
  return node.tagName === 'hr' || node.tagName === 'input' || node.children.some(visible)
}

function promptMarkup(apps: Appearance['apps'], selected: Set<string>, leading: string[], body: string) {
  const inline = new Set<string>()
  function split(value: string) {
    const nodes: ElementContent[] = []
    let start = 0
    for (const match of value.matchAll(reference)) {
      const token = match[0].replace(/\.+$/, '')
      const id = token.replace(/^@/, '')
      const attached = token.startsWith('@') && selected.has(id)
      if (!attached && !Object.hasOwn(apps, id)) continue
      if (attached) inline.add(id)
      if (start < match.index) nodes.push({ type: 'text', value: value.slice(start, match.index) })
      nodes.push(badge(id, attached))
      start = match.index + token.length
    }
    if (start < value.length) nodes.push({ type: 'text', value: value.slice(start) })
    return nodes
  }

  // Only process Markdown text, leaving links, code and HTML untouched.
  function visit(node: Root | Element) {
    node.children = node.children.flatMap<RootContent>(child => {
      if (child.type === 'text') return split(child.value)
      if (child.type === 'element' && !['pre', 'code', 'a'].includes(child.tagName)) visit(child)
      return [child]
    })
  }

  return () => (root: Root) => {
    // A whole prompt can parse as an unused link definition, e.g. "[ERROR]: Timeout".
    if (body.trim() && !root.children.some(visible)) {
      root.children = [{ type: 'element', tagName: 'p', properties: {}, children: [{ type: 'text', value: body }] }]
    } else visit(root)
    // Keep an explicit attachment visible even when its only reference is
    // inside a code block or link, or an older prompt omitted the token.
    const header = new Set(leading)
    for (const id of selected) if (!inline.has(id)) header.add(id)
    if (header.size) root.children.unshift({
      type: 'element', tagName: 'div', properties: { className: ['app-context'] },
      children: Array.from(header, id => badge(id, true)),
    })
  }
}

type Prompt = { text: string; appIds?: string[] }

export const UserText = memo(function UserText({ text, appIds }: Prompt) {
  const directory = useContext(Directory)
  const selected = new Set(appIds)
  // Shell drafts can put several selected apps on separate lines. Only lift
  // a leading run of standalone @tokens, preserving the original message.
  const prefix = /@([\w.-]+)(?:[ \t]*\r?\n|[ \t]+|$)/y
  const leading: string[] = []
  let start = 0
  for (let match = prefix.exec(text); match && selected.has(match[1]); match = prefix.exec(text)) {
    leading.push(match[1])
    start = prefix.lastIndex
  }
  const body = text.slice(start)
  return <Markdown remarkPlugins={plugins} components={promptComponents}
    rehypePlugins={[promptMarkup(directory?.apps ?? {}, selected, leading, body)]}>{body}</Markdown>
}, (a, b) => a.text === b.text && a.appIds?.join() === b.appIds?.join())
