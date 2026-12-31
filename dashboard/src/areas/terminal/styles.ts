/**
 * Podnest forbids styles that are written into the page as text, so that a trick with a text can
 * never change how it looks. xterm.js writes some there. This applies them in another way, which
 * the browser allows, as long as a terminal is open. Returns how to stop.
 */
export function applyStyles(within: HTMLElement): () => void {
  const sheet = new CSSStyleSheet()
  const readSheets = () => {
    const texts = [...within.querySelectorAll('style')].map((style) => style.textContent)
    sheet.replaceSync(texts.join('\n'))
  }
  // It runs before the browser draws, so nobody sees the wrong colors.
  const observer = new MutationObserver((changes) => {
    const isSheet = (node: Node) => node instanceof HTMLStyleElement
    if (changes.some(({ target, addedNodes }) => isSheet(target) || [...addedNodes].some(isSheet)))
      readSheets()
  })
  observer.observe(within, { childList: true, subtree: true })
  document.adoptedStyleSheets.push(sheet)
  readSheets()

  // xterm.js writes the color of a text as an attribute, and then sets its spacing, which drops a
  // color that the browser refused. So the color must count at once. xterm.js makes these elements
  // with the page's own document, whatever its option `documentOverride` says.
  const createElement = document.createElement.bind(document)
  document.createElement = (name: string, options?: ElementCreationOptions) => {
    const element = createElement(name, options)
    if (name === 'span') {
      element.setAttribute = (key, value) => {
        if (key === 'style') element.style.cssText = value
        else Element.prototype.setAttribute.call(element, key, value)
      }
    }
    return element
  }

  return () => {
    observer.disconnect()
    document.adoptedStyleSheets = document.adoptedStyleSheets.filter((other) => other !== sheet)
    // The browser's own function shows again.
    Reflect.deleteProperty(document, 'createElement')
  }
}
