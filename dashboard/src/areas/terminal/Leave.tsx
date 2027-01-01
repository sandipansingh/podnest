import { useBlocker, useRouter } from '@tanstack/react-router'
import type { RefObject } from 'react'
import { Button, buttonLook } from '../../ui'
import { Window } from '../../ui/Window'

type Props = {
  typed: RefObject<boolean>
  /** Whether it goes on for a moment without its page. */
  kept: boolean
}

/** Asks before the page of an open terminal is left, if somebody `typed` in it. */
export function Leave({ typed, kept }: Props) {
  const router = useRouter()
  const question = useBlocker({
    // After signing out, the server ends the terminal anyway.
    shouldBlockFn: ({ current, next }) =>
      !kept && typed.current && next.pathname !== current.pathname && next.pathname !== '/sign-in',
    // Nobody comes back to a closed browser tab, so this one asks for a kept one too.
    enableBeforeUnload: () => typed.current,
    withResolver: true,
  })
  if (question.status !== 'blocked') return null
  const { proceed, reset } = question
  const { href } = router.buildLocation({
    to: question.next.pathname,
    search: question.next.search,
  })
  return (
    <Window title="Leave the terminal?" close={reset}>
      <p>It closes with this page, and everything that runs in it ends.</p>
      <p className="text-muted">To keep it, open the other page in a new browser tab.</p>
      <div className="flex flex-wrap justify-end gap-2">
        <Button look="plain" onClick={reset}>
          Stay
        </Button>
        <a
          href={href}
          target="_blank"
          rel="noreferrer"
          className={buttonLook('plain')}
          onClick={reset}
        >
          Open in new tab
        </a>
        <Button look="warn" onClick={proceed}>
          Leave
        </Button>
      </div>
    </Window>
  )
}
