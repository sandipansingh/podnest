/**
 * Podnest forbids styles that are written into the page as text, so that a trick with a text can
 * never change how it looks. xterm.js writes some there. This applies them in another way, which
 * the browser allows, as long as a terminal is open. `open` puts the terminal into `within`.
 * Returns how to stop.
 */
export function applyStyles(within: HTMLElement, open: () => void): () => void {
  const sheet = new CSSStyleSheet()
  const sheets: HTMLElement[] = []
  const readSheets = () => {
    sheet.replaceSync(sheets.map((from) => (from.isConnected ? from.textContent : '')).join('\n'))
  }
  // It runs before the browser draws, so nobody sees the wrong colors.
  const observer = new MutationObserver((changes) => {
    if (changes.some(({ target }) => sheets.some((from) => from === target))) readSheets()
  })
  observer.observe(within, { childList: true, subtree: true })
  document.adoptedStyleSheets.push(sheet)

  // xterm.js writes the color of a text as an attribute, and then sets its spacing, which drops a
  // color that the browser refused. So the color must count at once. xterm.js makes these elements
  // with the page's own document, whatever its option `documentOverride` says.
  let opening = true
  const createElement = document.createElement.bind(document)
  document.createElement = (name: string, options?: ElementCreationOptions) => {
    // xterm.js makes its style sheets while it opens. As templates they are only text, so the
    // browser does not report each change of them as an error.
    if (name === 'style' && opening) {
      const from = createElement('template')
      sheets.push(from)
      return from
    }
    const element = createElement(name, options)
    if (name === 'span') {
      element.setAttribute = (key, value) => {
        if (key === 'style') element.style.cssText = value
        else Element.prototype.setAttribute.call(element, key, value)
      }
    }
    return element
  }

  open()
  opening = false
  readSheets()

  return () => {
    observer.disconnect()
    document.adoptedStyleSheets = document.adoptedStyleSheets.filter((other) => other !== sheet)
    // The browser's own function shows again.
    Reflect.deleteProperty(document, 'createElement')
  }
}
