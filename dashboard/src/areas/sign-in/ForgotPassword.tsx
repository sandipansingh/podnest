import { useState } from 'react'
import { api } from '../../api/client'
import { Field, Load, Problem, Submit } from '../../ui'
import { focus } from '../../ui/fields'
import { SignedOutFrame } from '../../ui/SignedOutFrame'

export const signInLink = (
  <a href="/sign-in" className="self-start text-muted underline hover:text-text">
    Back to signing in
  </a>
)

/** Asks for an email with a link for a new password. */
export default function ForgotPassword() {
  const [sentTo, setSentTo] = useState<string>()
  const choice = api.useQuery('get', '/sign-in/forgot-password')
  const ask = api.useMutation('post', '/sign-in/forgot-password', {
    onSuccess: (_, { body }) => setSentTo(body.email),
  })
  return (
    <SignedOutFrame
      // A new frame, because the old one says WELCOME after everything that worked.
      key={sentTo}
      title={sentTo ? 'Look in your mailbox' : 'Forgot password'}
      word={sentTo ? 'ON ITS WAY' : 'NO WORRY'}
    >
      <Load query={choice}>
        {({ available }) =>
          !available ? (
            <p>
              This Podnest does not send emails for new passwords. Ask its owner for a link. Whoever
              runs the server can also set a new one there with{' '}
              <code className="wrap-anywhere">podnest-admin</code>.
            </p>
          ) : sentTo ? (
            <>
              <p aria-live="polite" className="wrap-anywhere">
                If {sentTo} has an account here, an email with a link is on its way. The link works
                once, for 30 minutes.
              </p>
              <p className="text-muted">
                Nothing there after a few minutes? Look in the spam folder.
              </p>
            </>
          ) : (
            <form
              className="flex flex-col gap-4"
              onSubmit={(event) => {
                event.preventDefault()
                const email = String(new FormData(event.currentTarget).get('email') ?? '').trim()
                ask.mutate({ body: { email } })
              }}
            >
              <Field
                ref={focus}
                label="Email"
                name="email"
                type="email"
                autoComplete="username"
                placeholder="you@example.com"
                hint="We send you a link to choose a new password."
                required
                error={ask.error}
              />
              <Problem error={ask.error} fields={['email']} />
              <Submit pending={ask.isPending}>Send the link</Submit>
            </form>
          )
        }
      </Load>
      {signInLink}
    </SignedOutFrame>
  )
}
