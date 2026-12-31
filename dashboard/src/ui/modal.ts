import { type RefObject, useEffect, useEffectEvent, useLayoutEffect } from 'react'

/** The open ones, the newest last. */
const open: HTMLDialogElement[] = []

/**
 * For a `<dialog>` that is open for as long as it is shown: give it the answer as props. `leave`
 * runs when somebody wants to get out with Escape, or with the back button of a phone.
 */
export function useModal(ref: RefObject<HTMLDialogElement | null>, leave: () => void) {
  // Not `useEffect`: that closes it after it has left the page, and then the browser does not give
  // the keyboard back to the button that opened it.
  useLayoutEffect(() => {
    const element = ref.current
    if (!element) return
    element.showModal()
    open.push(element)
    return () => {
      open.splice(open.indexOf(element), 1)
      element.close()
    }
  }, [ref])

  const onKey = useEffectEvent((event: KeyboardEvent) => {
    if (event.key !== 'Escape' || event.defaultPrevented || event.isComposing) return
    // Only the one on top.
    if (open.at(-1) !== ref.current) return
    // Otherwise the browser closes it by itself at the second Escape, without asking.
    event.preventDefault()
    leave()
  })
  useEffect(() => {
    document.addEventListener('keydown', onKey)
    return () => document.removeEventListener('keydown', onKey)
  }, [])

  return {
    ref,
    onCancel: (event: { preventDefault: () => void; target: unknown }) => {
      if (event.target !== ref.current) return
      // The parent takes it away, so that both never disagree.
      event.preventDefault()
      leave()
    },
    onClose: () => {
      // The browser closed it without asking.
      if (!ref.current || ref.current.open) return
      ref.current.showModal()
      leave()
    },
  }
}
