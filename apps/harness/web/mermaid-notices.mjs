import { appendFileSync, readFileSync } from 'node:fs'

// Vite's license report only covers the main bundle, excluding worker modules.
const manifest = import.meta.resolve('mermaid/package.json')
const notices = ['LICENSE', 'THIRD_PARTY_NOTICES'].map(file => readFileSync(new URL(file, manifest), 'utf8'))
appendFileSync('dist/dependencies.md', '\n## mermaid and @mermaid-js packages\n\n' + notices.join('\n'))
