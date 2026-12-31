import {
  createContext,
  type ReactNode,
  use,
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
} from 'react'
import { ApiError, codeOf } from '../../api/client'
import type { Me } from '../../api/schema'
import { Button } from '../../ui'
import { SignInForm } from '../sign-in/SignInForm'

type Send = <T>(request: () => Promise<T>) => Promise<T>

const Again = createContext<Send>((request) => request())

/**
 * For changes to how a person signs in. The server refuses them if the last sign-in is over 10
 * minutes old. Then this asks the person to sign in, and sends the same request again.
 */
export const useAgain = () => use(Again)

type Waiting = { signedIn: () => void; close: () => void }

export function AskAgain({ me, children }: { me: Me; children: ReactNode }) {
  const [waiting, setWaiting] = useState<Waiting>()
  const send = useCallback<Send>(async (request) => {
    try {
      return await request()
    } catch (error) {
      if (codeOf(error) !== 'sign_in_again') throw error
    }
    try {
      await new Promise<void>((signedIn, stop) => {
        const close = () => stop(new ApiError('cancelled', 'Nothing was changed.'))
        setWaiting({ signedIn, close })
      })
    } finally {
      setWaiting(undefined)
    }
    return request()
  }, [])
  return (
    <Again value={send}>
      {children}
      {waiting && <Dialog me={me} {...waiting} />}
    </Again>
  )
}

function Dialog({ me, signedIn, close }: Waiting & { me: Me }) {
  const dialog = useRef<HTMLDialogElement>(null)
  const title = useId()
  useEffect(() => {
    const element = dialog.current
    element?.showModal()
    return () => element?.close()
  }, [])
  return (
    <dialog
      ref={dialog}
      aria-labelledby={title}
      onCancel={(event) => {
        event.preventDefault()
        close()
      }}
      className="m-auto w-full max-w-md rounded-md border border-line bg-panel p-6 text-text backdrop:bg-page/70"
    >
      <div className="flex flex-col gap-4">
        <h2 id={title} className="text-lg font-medium">
          Show that it is you
        </h2>
        <p className="text-muted">
          You signed in a while ago, and this changes how you sign in. With another account or the
          company login you leave this page, so try again when you are back.
        </p>
        <SignInForm
          email={me.email}
          search={`?next=${encodeURIComponent(window.location.pathname)}`}
          done={(userId) => {
            // A passkey can belong to someone else, who is signed in from now on.
            if (userId === me.id) signedIn()
            else window.location.reload()
          }}
        />
        <Button look="plain" onClick={close}>
          Cancel
        </Button>
      </div>
    </dialog>
  )
}
