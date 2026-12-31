/**
 * Podnest forbids styles that are written into the page as text, so that a trick with a text can
 * never change how it looks. xterm.js writes some there. This applies those below one element in
 * another way, which the browser allows. Returns how to stop.
 */
export function applyStyles(within: HTMLElement): () => void {
  const sheet = new CSSStyleSheet()
  const readSheets = () => {
    const texts = [...within.querySelectorAll('style')].map((style) => style.textContent)
    sheet.replaceSync(texts.join('\n'))
  }
  // It runs before the browser draws, so nobody sees the wrong colors.
  const observer = new MutationObserver((changes) => {
    let sheets = false
    for (const { target, addedNodes } of changes) {
      sheets ||= target instanceof HTMLStyleElement
      for (const node of addedNodes) {
        if (node instanceof HTMLStyleElement) sheets = true
        else if (node instanceof HTMLElement) {
          for (const element of [node, ...node.querySelectorAll<HTMLElement>('[style]')]) {
            element.style.cssText = element.getAttribute('style') ?? ''
          }
        }
      }
    }
    if (sheets) readSheets()
  })
  observer.observe(within, { childList: true, subtree: true })
  document.adoptedStyleSheets.push(sheet)
  readSheets()
  return () => {
    observer.disconnect()
    document.adoptedStyleSheets = document.adoptedStyleSheets.filter((other) => other !== sheet)
  }
}
