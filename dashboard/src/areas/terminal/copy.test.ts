import { expect, test, vi } from 'vitest'
import { copyKey } from './copy'

const press = (more: Partial<KeyboardEvent>, selected = '', mac = false) => {
  const preventDefault = vi.fn()
  const clearSelection = vi.fn()
  const usual = { type: 'keydown', ctrlKey: true, shiftKey: false, altKey: false, metaKey: false }
  const event = { ...usual, key: 'c', code: 'KeyC', preventDefault, ...more } as KeyboardEvent
  vi.stubGlobal('navigator', { clipboard: { writeText: async () => undefined } })
  const goesOn = copyKey(event, { getSelection: () => selected, clearSelection }, mac)
  vi.unstubAllGlobals()
  return {
    goesOn,
    copied: clearSelection.mock.calls.length > 0,
    kept: preventDefault.mock.calls.length > 0,
  }
}

test('Ctrl+C copies only what is selected, and else stops the program', () => {
  expect(press({})).toEqual({ goesOn: true, copied: false, kept: false })
  expect(press({}, 'text')).toEqual({ goesOn: false, copied: true, kept: true })
  expect(press({ key: 'с', code: 'KeyC' }, 'text').copied).toBe(true)
  expect(press({ key: 'v', code: 'KeyV' }, 'text').goesOn).toBe(true)
  expect(press({ ctrlKey: false }, 'text').goesOn).toBe(true)
  expect(press({ altKey: true }, 'text').goesOn).toBe(true)
})

test('Ctrl+Shift+C never opens the tools of the browser', () => {
  const shift = { shiftKey: true, key: 'C' }
  expect(press(shift, 'text')).toEqual({ goesOn: false, copied: true, kept: true })
  expect(press(shift)).toEqual({ goesOn: false, copied: false, kept: true })
})

test('on a Mac, Ctrl+C stays with the program', () => {
  expect(press({}, 'text', true)).toEqual({ goesOn: true, copied: false, kept: false })
})

test('holding Ctrl+C after a copy does not stop the program', () => {
  expect(press({}, 'text').copied).toBe(true)
  expect(press({ repeat: true })).toEqual({ goesOn: false, copied: false, kept: true })
  // Pressed again, it does.
  expect(press({}).goesOn).toBe(true)
  expect(press({ repeat: true }).goesOn).toBe(true)
})
