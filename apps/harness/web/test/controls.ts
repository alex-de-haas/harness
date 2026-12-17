import { beforeEach, vi } from 'vitest'
import { fireEvent, screen } from '@testing-library/react'

// jsdom has no layout or scrolling. Radix measures the form controls and
// scrolls the focused option into view when the list opens.
beforeEach(() => {
  vi.stubGlobal('ResizeObserver', class {
    observe() {}
    unobserve() {}
    disconnect() {}
  })
  HTMLElement.prototype.scrollIntoView ??= () => {}
})

export async function chooseOption(field: string, label: string) {
  fireEvent.keyDown(screen.getByRole('combobox', { name: field }), { key: 'Enter' })
  fireEvent.click(await screen.findByRole('option', { name: label }))
}
