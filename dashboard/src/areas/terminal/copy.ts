type Selected = { getSelection: () => string; clearSelection: () => void }

/** On a Mac, Cmd+C copies without any help, and Ctrl+C is only for the program. */
const isMac = /^Mac/.test(navigator.platform)

/** The last key press copied, and may still be held. */
let hasCopied = false

/**
 * Lets Ctrl+Shift+C copy, and Ctrl+C while something is selected. Without a selection, Ctrl+C goes to
 * the program as always. Returns whether the key still belongs to the terminal.
 */
export function copyKey(event: KeyboardEvent, terminal: Selected, mac = isMac): boolean {
  const { type, ctrlKey, shiftKey, altKey, metaKey, key, code } = event
  // On a keyboard with other letters, the C is where others have it.
  const isC = /^[\x20-\x7e]$/.test(key) ? key.toLowerCase() === 'c' : code === 'KeyC'
  if (mac || !isC || !ctrlKey || altKey || metaKey) return true
  const text = terminal.getSelection()
  if (type === 'keydown' && !event.repeat) hasCopied = text !== ''
  // The browser repeats a held key, and by now nothing is selected.
  if (!shiftKey && !text && !(event.repeat && hasCopied)) return true
  // Otherwise the browser opens its own tools with Ctrl+Shift+C.
  event.preventDefault()
  if (type === 'keydown' && text) {
    copy(text)
    // So that the next Ctrl+C stops the program.
    terminal.clearSelection()
  }
  return false
}

/** Browsers have the clipboard only with HTTPS, and this older way everywhere. */
function copy(text: string) {
  if (navigator.clipboard) return void navigator.clipboard.writeText(text).catch(() => old(text))
  old(text)
}

function old(text: string) {
  const fill = (event: ClipboardEvent) => {
    event.clipboardData?.setData('text/plain', text)
    event.preventDefault()
    // The terminal would put its own selection there, which is gone by now.
    event.stopImmediatePropagation()
  }
  document.addEventListener('copy', fill, { capture: true, once: true })
  document.execCommand('copy')
  document.removeEventListener('copy', fill, { capture: true })
}
