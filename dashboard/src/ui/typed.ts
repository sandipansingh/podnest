import { type RefObject, useLayoutEffect, useRef } from 'react'

const TEXT = 'textarea, input:not([type=search], [type=checkbox], [type=radio], [type=file])'

/**
 * Tells whether somebody typed in here and would lose it. It looks at the fields themselves, so that
 * no page has to say it. What the page wrote before a person got to the field does not count.
 */
export function useTyped(place: RefObject<HTMLElement | null>): () => boolean {
  const before = useRef(new Map<HTMLInputElement | HTMLTextAreaElement, string>())
  useLayoutEffect(() => {
    const element = place.current
    const remember = ({ target }: Event) => {
      if (!(target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement)) return
      if (target.matches(TEXT) && !before.current.has(target))
        before.current.set(target, target.value)
    }
    element?.addEventListener('focusin', remember)
    element?.addEventListener('beforeinput', remember)
    return () => {
      element?.removeEventListener('focusin', remember)
      element?.removeEventListener('beforeinput', remember)
    }
  }, [place])
  return () =>
    // A field that is gone was saved, or belongs to another choice.
    [...before.current].some(([field, text]) => field.isConnected && field.value !== text)
}
