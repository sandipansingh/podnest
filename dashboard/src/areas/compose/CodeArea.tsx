import type { ComponentProps, KeyboardEvent } from 'react'
import { useRef } from 'react'
import { TextArea } from '../../ui/fields'
import { type Insert, keyIn } from './typing'

/**
 * A field for YAML and other code: Enter keeps the indent, and Tab adds two spaces. Escape and then
 * Tab leaves it, for people who use only the keyboard.
 */
export function CodeArea({ hint, ...props }: ComponentProps<typeof TextArea>) {
  const leaves = useRef(false)
  const press = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    const { key, shiftKey, ctrlKey, altKey, metaKey } = event
    if (key === 'Shift') return
    const leave = leaves.current
    leaves.current = key === 'Escape'
    const other = shiftKey || ctrlKey || altKey || metaKey || event.nativeEvent.isComposing
    if (other || (leave && key === 'Tab')) return
    const area = event.currentTarget
    const insert = keyIn(key, area.value, area.selectionStart, area.selectionEnd)
    if (insert && type(area, insert)) event.preventDefault()
  }
  return (
    <TextArea
      {...props}
      hint={[hint, 'Tab adds spaces. To leave the field, press Escape first.']
        .filter(Boolean)
        .join(' ')}
      onKeyDown={press}
      onBlur={() => (leaves.current = false)}
    />
  )
}

/** Like typing, so that the browser can take it back and the form hears of it. */
function type(area: HTMLTextAreaElement, { from, to, text, select }: Insert) {
  const { selectionStart, selectionEnd } = area
  area.setSelectionRange(from, to)
  // Nothing else keeps the undo of the browser.
  const done = document.execCommand('insertText', false, text)
  if (!done) area.setSelectionRange(selectionStart, selectionEnd)
  else if (select) area.setSelectionRange(from, from + text.length)
  return done
}
