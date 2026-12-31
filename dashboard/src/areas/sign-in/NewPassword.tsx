import { useEffect, useState } from 'react'
import { api, codeOf } from '../../api/client'
import { buttonLook, Field, Problem, Submit } from '../../ui'
import { focus } from '../../ui/fields'
import { SignedOutFrame } from '../../ui/SignedOutFrame'
import { signInLink } from './ForgotPassword'

/** Where the link of the email leads. */
export default function NewPassword() {
  const [ticket] = useState(
    () => new URLSearchParams(window.location.hash.slice(1)).get('ticket') ?? '',
  )
  // The link is as good as a password, so it does not stay in the address and the history.
  useEffect(() => {
    if (ticket) window.history.replaceState(window.history.state, '', window.location.pathname)
  }, [ticket])
  const save = api.useMutation('post', '/sign-in/new-password', { gcTime: 0 })
  if (save.isSuccess)
    return (
      <SignedOutFrame key="done" title="Your password was changed" word="ALL SET">
        <p aria-live="polite">You were signed out everywhere. Sign in with your new password.</p>
        {/* A full load, so that nothing of the time before stays in memory. */}
        <a href="/sign-in" className={`${buttonLook('main')} h-10`}>
          Sign in
        </a>
      </SignedOutFrame>
    )
  const ended = !ticket || codeOf(save.error) === 'forbidden'
  return (
    <SignedOutFrame title="Choose a new password" word="NEW KEY">
      {ended ? (
        <>
          <p role="alert">This link is too old, was used already, or is not complete.</p>
          <a href="/sign-in/forgot-password" className={`${buttonLook('main')} h-10`}>
            Ask for a new link
          </a>
        </>
      ) : (
        <form
          className="flex flex-col gap-4"
          onSubmit={(event) => {
            event.preventDefault()
            const password = String(new FormData(event.currentTarget).get('password') ?? '')
            save.mutate({ body: { ticket, password } })
          }}
        >
          <Field
            ref={focus}
            label="New password"
            name="password"
            type="password"
            autoComplete="new-password"
            minLength={10}
            required
            hint="At least 10 characters. It signs you out everywhere."
            error={save.error}
          />
          <Problem error={save.error} fields={['password']} />
          <Submit pending={save.isPending}>Save new password</Submit>
        </form>
      )}
      {signInLink}
    </SignedOutFrame>
  )
}
