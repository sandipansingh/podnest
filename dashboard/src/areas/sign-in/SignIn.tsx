import { useState } from 'react'
import { SignedOutFrame } from '../../ui/SignedOutFrame'
import { Problem } from '../../ui'
import { nextPage } from './next'
import { problemIn } from './problems'
import { SignInForm } from './SignInForm'

export default function SignIn() {
  const [problem] = useState(() => problemIn(window.location.search))
  return (
    <SignedOutFrame title="Sign in">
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
        done={() => window.location.replace(nextPage(window.location.search))}
      />
    </SignedOutFrame>
  )
}
