import { Link, useNavigate } from '@tanstack/react-router'
import { useState } from 'react'
import { api, codeOf } from '../../api/client'
import { Field, Problem, Submit } from '../../ui'
import { SignedOutFrame, welcome } from '../../ui/SignedOutFrame'

/** The installer shows a link to this screen, with a token that works once. */
export default function Setup() {
  const [token] = useState(() => new URLSearchParams(window.location.search).get('token') ?? '')
  const navigate = useNavigate()
  const setup = api.useMutation('post', '/setup', {
    onSuccess: () => welcome(() => void navigate({ to: '/projects', replace: true })),
  })

  const send = (form: FormData) => {
    const text = (name: string) => String(form.get(name) ?? '')
    setup.mutate({
      body: {
        token,
        name: text('name'),
        email: text('email'),
        password: text('password'),
        team_name: text('team_name'),
      },
    })
  }

  return (
    <SignedOutFrame title="Set up Podnest" word="NEW HERE?" welcomes>
      <p className="text-muted">Create the first account. It owns this install.</p>
      <form
        className="flex flex-col gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          send(new FormData(event.currentTarget))
        }}
      >
        <Field label="Your name" name="name" autoComplete="name" required error={setup.error} />
        <Field
          label="Email"
          name="email"
          type="email"
          autoComplete="email"
          required
          error={setup.error}
        />
        <Field
          label="Password"
          name="password"
          type="password"
          autoComplete="new-password"
          minLength={10}
          required
          hint="At least 10 characters."
          error={setup.error}
        />
        <Field
          label="Team name"
          name="team_name"
          autoComplete="organization"
          maxLength={200}
          hint="Your company or group. Empty means your own name. You can change it later."
          error={setup.error}
        />
        <Problem error={setup.error} fields={['name', 'email', 'password']} />
        {codeOf(setup.error) === 'conflict' && (
          <Link to="/sign-in" className="underline">
            Sign in
          </Link>
        )}
        <Submit pending={setup.isPending} done={setup.isSuccess}>
          Create account
        </Submit>
      </form>
    </SignedOutFrame>
  )
}
