import { render } from 'mermaid'

export type Request = { source: string; theme: 'light' | 'dark' }
export type Diagram = { src: string; width: number; height: number }

self.onmessage = async ({ data }: MessageEvent<Request>) => {
  try {
    const { svg, width, height } = await render('diagram', data.source, {
      config: {
        theme: data.theme === 'dark' ? 'dark' : 'default',
        securityLevel: 'stricter', imageLabels: false,
        limits: { maxNodes: 500, maxEdges: 500 },
      },
    })
    // Only expose an image. Never mount SVG or activate diagram handlers in the chat.
    const src = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(svg)
    self.postMessage({ src, width, height } satisfies Diagram)
  } catch {
    self.postMessage(null)
  }
}
