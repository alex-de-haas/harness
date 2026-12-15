import { defineConfig } from '@playwright/test'

const baseURL = 'http://127.0.0.1:5259'
export default defineConfig({
  testDir: './test',
  testMatch: '**/*.pw.mjs',
  use: {
    baseURL,
    channel: process.env.PW_CHANNEL || undefined,
    screenshot: 'only-on-failure',
    serviceWorkers: 'block',
  },
  webServer: {
    command: 'npx vite preview --host 127.0.0.1 --port 5259 --strictPort',
    url: baseURL,
  },
})
