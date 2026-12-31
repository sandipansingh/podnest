import { renderToStaticMarkup } from 'react-dom/server'
import { afterEach, expect, test, vi } from 'vitest'
import { Copy, CopyButton } from './Copy'

afterEach(() => vi.unstubAllGlobals())
const withClipboard = () => vi.stubGlobal('navigator', { clipboard: { writeText: async () => {} } })

test('the button says what it copies', () => {
  withClipboard()
  const html = renderToStaticMarkup(<CopyButton text="dig podnest.dev" label="the command" />)
  expect(html).toContain('aria-label="Copy the command"')
  // It says nothing before someone copies.
  expect(html).toMatch(/<output[^>]*><\/output>/)
})

test('without a clipboard there is no button, and the text can still be selected', () => {
  vi.stubGlobal('navigator', {})
  const html = renderToStaticMarkup(<Copy text="dig podnest.dev" label="the command" />)
  expect(html).not.toContain('<button')
  expect(html).toContain('select-all')
  expect(html).toContain('dig podnest.dev')
})
