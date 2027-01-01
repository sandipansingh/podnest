import { useEffect, useState } from 'react'
import { SignedOutFrame, welcome } from '../../ui/SignedOutFrame'
import { Problem } from '../../ui'
import { nextPage, takeNext } from './next'
import { problemIn } from './problems'
import { SignInForm } from './SignInForm'

export default function SignIn() {
  const [problem] = useState(() => problemIn(window.location.search))
  // Google and others come back here if a code is needed too. The ticket is taken out of the address,
  // so that it does not stay in the history.
  const [ticket] = useState(
    () => new URLSearchParams(window.location.hash.slice(1)).get('ticket') ?? undefined,
  )
  useEffect(() => {
    if (!ticket) return
    const { pathname, search } = window.location
    window.history.replaceState(window.history.state, '', pathname + search)
  }, [ticket])
  return (
    <SignedOutFrame title="Sign in" word="HELLO">
      {problem && (
        <>
          <Problem error={new Error(problem)} />
          {/* People also come back here after connecting their account while signed in. */}
          <p className="text-muted">
            Already signed in?{' '}
            <a href="/account" className="text-text underline">
              Open your account
            </a>
          </p>
        </>
      )}
      {/* A full load: the next page may not be one of the dashboard, and nothing of the time before
          stays in memory. */}
      <SignInForm
        search={window.location.search}
        ticket={ticket}
        done={() =>
          welcome(() =>
            window.location.replace(ticket ? takeNext() : nextPage(window.location.search)),
          )
        }
      />
    </SignedOutFrame>
  )
}
