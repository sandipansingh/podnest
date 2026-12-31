import { useLayoutEffect, useRef } from 'react'

/** For a `<dialog>` that is open for as long as it is shown. Give it the answer as `ref`. */
export function useModal() {
  const dialog = useRef<HTMLDialogElement>(null)
  // Not `useEffect`: that closes it after it has left the page, and then the browser does not give
  // the keyboard back to the button that opened it.
  useLayoutEffect(() => {
    const element = dialog.current
    element?.showModal()
    return () => element?.close()
  }, [])
  return dialog
}
