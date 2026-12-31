import { type MutationState, useMutationState } from '@tanstack/react-query'
import { type ReactNode, type RefObject, useEffect, useEffectEvent, useRef, useState } from 'react'
import { codeOf } from '../api/client'
import { Logo, useBranding, useTitle } from './branding'
import { Cabinet } from './Cabinet'
import { lessMotion } from './motion'
import { reaction } from './reaction'

/**
 * Goes on a moment after signing in, so that people see that it worked. It returns nothing to wait
 * for: a request only counts as done when its `onSuccess` is.
 */
export const welcome = (next: () => void) => void setTimeout(next, lessMotion() ? 0 : 900)

type Props = {
  title: string
  /** What the display of the cabinet says first. At most ten letters. */
  word: string
  /** For pages that make an account: a pod with the new name moves in. */
  welcomes?: boolean
  children: ReactNode
}

/** The frame of the screens before someone is signed in: a form, and a cabinet that reacts to it. */
export function SignedOutFrame({ title, word, welcomes, children }: Props) {
  useTitle(title)
  const { name: brand } = useBranding()
  const page = useRef<HTMLElement>(null)
  const [answer, forget] = useAnswer()
  const { field, typed, guest } = useTyping(page, forget)
  const reacts = reaction({ word, field, typed, status: answer })
  return (
    <div className="signed-out relative grid min-h-dvh overflow-x-clip max-lg:grid-rows-[auto_1fr] lg:grid-cols-[minmax(440px,43fr)_57fr]">
      <div className="relative flex min-w-0 flex-col px-6 pt-7 pb-6 max-lg:order-2 sm:px-10 lg:py-9">
        <div className="max-lg:text-center">
          <Logo className="h-7 max-lg:mx-auto" />
        </div>
        <main
          ref={page}
          className={`signed-out-page mx-auto flex w-full max-w-[368px] flex-1 flex-col justify-center gap-[18px] py-8 max-lg:justify-start max-lg:pt-6 max-lg:[&>h1]:text-center max-lg:[&>p]:text-center ${reacts.mood === 'no' ? 'shake' : ''}`}
        >
          <h1 className="mb-1 text-[27px] leading-[1.15] font-semibold tracking-[-0.022em]">
            {title}
          </h1>
          {children}
        </main>
        {brand === 'Podnest' && (
          <footer className="flex gap-4 text-[13px] text-muted max-lg:justify-center">
            <a href="https://podnest.dev" className="transition-colors hover:text-text">
              podnest.dev
            </a>
            <a
              href="https://github.com/sandipansingh/podnest"
              className="transition-colors hover:text-text"
            >
              GitHub
            </a>
          </footer>
        )}
      </div>
      <div className="relative max-lg:pb-1 lg:sticky lg:top-0 lg:h-dvh lg:overflow-hidden">
        <Cabinet {...reacts} guest={welcomes ? guest : undefined} />
      </div>
    </div>
  )
}

/** Which field is in use. Of a password, it only says whether there is one. */
function useTyping(page: RefObject<HTMLElement | null>, forget: () => void) {
  const [field, setField] = useState('')
  const [typed, setTyped] = useState(false)
  const [guest, setGuest] = useState('')
  const type = useEffectEvent(({ target }: Event) => {
    forget()
    if (!(target instanceof HTMLInputElement)) return
    if (target.name === 'password') setTyped(target.value !== '')
    if (target.name === 'name') setGuest(target.value.trim().split(/\s/)[0] ?? '')
  })
  useEffect(() => {
    const element = page.current
    if (!element) return
    const inUse = (target: unknown) =>
      setField(target instanceof HTMLInputElement ? target.name : '')
    const enter = ({ target }: Event) => inUse(target)
    // A field can have the focus from the start, such as the one for the two-factor code.
    if (element.contains(document.activeElement)) inUse(document.activeElement)
    const leave = () => setField('')
    element.addEventListener('focusin', enter)
    element.addEventListener('focusout', leave)
    element.addEventListener('input', type)
    return () => {
      element.removeEventListener('focusin', enter)
      element.removeEventListener('focusout', leave)
      element.removeEventListener('input', type)
    }
  }, [page])
  return { field, typed, guest }
}

/** What the server said to the last thing that was sent from this page, until someone types again. */
function useAnswer() {
  const [begin] = useState(() => Date.now())
  const [seen, setSeen] = useState(0)
  // Not the whole state: it also holds the password that was sent.
  const last = useMutationState({
    select: ({ state }) => ({ sent: state.submittedAt, status: answerOf(state as MutationState) }),
  }).at(-1)
  const sent = last?.sent ?? 0
  const status = sent >= begin && sent > seen ? last?.status : undefined
  return [status, () => setSeen(sent)] as const
}

function answerOf({
  status,
  data,
  error,
}: MutationState): 'pending' | 'error' | 'success' | undefined {
  // The password was right, but the code is still missing.
  const halfway = typeof data === 'object' && data !== null && 'ticket' in data
  // Nothing was wrong, this team only signs in another way.
  const elsewhere = codeOf(error) === 'company_login_needed'
  return status === 'idle' || halfway || elsewhere ? undefined : status
}
