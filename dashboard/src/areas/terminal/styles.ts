/**
 * Podnest forbids styles in the page itself, so that a trick with a text can never change how it
 * looks. xterm.js writes some there. These two take them another way that the browser allows.
 */

/** A `document` whose elements accept `setAttribute('style', …)`, which xterm.js uses for colors. */
export function documentForStyles(): Document {
  return new Proxy(document, {
    get(real, name) {
      if (name === 'createElement') {
        return (tag: string) => {
          const element = real.createElement(tag)
          if (tag === 'span') {
            element.setAttribute = (attribute: string, value: string) => {
              if (attribute === 'style') element.style.cssText = value
              else Element.prototype.setAttribute.call(element, attribute, value)
            }
          }
          return element
        }
      }
      const value: unknown = Reflect.get(real, name, real)
      return typeof value === 'function' ? value.bind(real) : value
    },
  })
}

/** Applies every `<style>` below this element. Returns how to stop. */
export function applyStyles(within: HTMLElement): () => void {
  const sheet = new CSSStyleSheet()
  const update = () => {
    const texts = [...within.querySelectorAll('style')].map((style) => style.textContent)
    sheet.replaceSync(texts.join('\n'))
  }
  document.adoptedStyleSheets.push(sheet)
  const observer = new MutationObserver((changes) => {
    const about = ({ target, addedNodes }: MutationRecord) =>
      target instanceof HTMLStyleElement ||
      [...addedNodes].some((node) => node instanceof HTMLStyleElement)
    if (changes.some(about)) update()
  })
  observer.observe(within, { childList: true, subtree: true })
  update()
  return () => {
    observer.disconnect()
    document.adoptedStyleSheets = document.adoptedStyleSheets.filter((other) => other !== sheet)
  }
}
