import { useMutation, useQuery } from '@tanstack/react-query'
import { useRef, useState } from 'react'
import { api, client, codeOf } from '../../api/client'
import type { InviteDetails } from '../../api/schema'
import { Button, buttonLook, Field, Load, Problem, Submit } from '../../ui'
import { openLoginPage } from '../sign-in/leave'
import { keepNext } from '../sign-in/next'
import { dayInWords } from '../teams/ends'
import { SignedOutFrame, welcome } from '../../ui/SignedOutFrame'

export default function Join() {
  const [token] = useState(() => new URLSearchParams(window.location.search).get('token') ?? '')
  const invite = useQuery({
    // Without the token, which is as good as a password.
    queryKey: ['invite'],
    enabled: token !== '',
    queryFn: async () => (await client.POST('/sign-in/invite/check', { body: { token } })).data!,
  })
  return (
    <SignedOutFrame title="Join a team" word="COME IN" welcomes>
      {token === '' || codeOf(invite.error) === 'not_found' ? (
        <p>
          This invite does not work. It may be too old, used already or taken back. Ask for a new
          one.
        </p>
      ) : (
        <Load query={invite}>{(details) => <Ask token={token} invite={details} />}</Load>
      )}
    </SignedOutFrame>
  )
}

function Ask({ token, invite }: { token: string; invite: InviteDetails }) {
  // Asks by itself, because `/me` failing would lead to the sign-in page.
  const me = useQuery({
    queryKey: ['invite', 'me'],
    queryFn: async () => {
      try {
        return (await client.GET('/me')).data ?? null
      } catch (error) {
        if (codeOf(error) === 'signed_out') return null
        throw error
      }
    },
  })
  const join = api.useMutation('post', '/sign-in/invite', {
    // A full load, so that nothing of the time before stays in memory.
    onSuccess: () => welcome(() => window.location.replace('/projects')),
  })
  // The browser sends the token back to this page after signing in.
  const signIn = `/sign-in?next=${encodeURIComponent(`/invite?token=${encodeURIComponent(token)}`)}`
  return (
    <>
      <p className="break-words">
        You are invited to <strong className="font-medium">{invite.team}</strong> as {invite.role},
        with the email {invite.email}.
        {invite.ends_at && ` Your access lasts until ${dayInWords(invite.ends_at)}.`}
      </p>
      <Load query={me}>
        {(person) => {
          const next = join.isSuccess && (
            <output className="text-muted">
              You are in. If nothing opens,{' '}
              <a href="/projects" className="text-text underline">
                open your projects
              </a>
              .
            </output>
          )
          if (person?.email === invite.email) {
            return (
              <>
                <p className="text-muted">You are signed in as {person.name}.</p>
                <Problem error={join.error} />
                <Button
                  disabled={join.isPending || join.isSuccess}
                  onClick={() => join.mutate({ body: { token } })}
                >
                  Join
                </Button>
                {next}
              </>
            )
          }
          if (person) {
            return (
              <>
                <p>
                  You are signed in as {person.email}, but this invite is for another email. Sign in
                  with that one.
                </p>
                <SignOut to={signIn} />
              </>
            )
          }
          return (
            <>
              <NewAccount
                token={token}
                email={invite.email}
                pending={join.isPending}
                done={join.isSuccess}
                error={join.error}
                send={(name, password) => join.mutate({ body: { token, name, password } })}
              />
              {next || (
                <>
                  <CompanyLogins token={token} email={invite.email} />
                  <p className="text-muted">
                    Do you have an account already?{' '}
                    <a href={signIn} className="text-text underline">
                      Sign in first
                    </a>
                  </p>
                </>
              )}
            </>
          )
        }}
      </Load>
    </>
  )
}

/** The company logins for this email, if there are any. */
function CompanyLogins({ token, email }: { token: string; email: string }) {
  const found = api.useQuery('get', '/sso/find', { params: { query: { email } } })
  return found.data?.map(({ id, name }) => (
    <a
      key={id}
      href={`/api/v1/sso/${encodeURIComponent(id)}/start?invite=${encodeURIComponent(token)}`}
      className={buttonLook('plain')}
    >
      Join with {name}
    </a>
  ))
}

function SignOut({ to }: { to: string }) {
  const signOut = api.useMutation('post', '/sign-out', {
    onSuccess: () => window.location.assign(to),
  })
  return (
    <>
      <Problem error={signOut.error} />
      <Button disabled={signOut.isPending} onClick={() => signOut.mutate({})}>
        Sign in as someone else
      </Button>
    </>
  )
}

function NewAccount(props: {
  token: string
  email: string
  pending: boolean
  done: boolean
  error: unknown
  send: (name: string, password: string) => void
}) {
  const element = useRef<HTMLFormElement>(null)
  const [error, setError] = useState<unknown>()
  const wrong = error ?? props.error
  return (
    <form
      ref={element}
      className="flex flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        setError(undefined)
        const form = new FormData(event.currentTarget)
        props.send(String(form.get('name')), String(form.get('password')))
      }}
    >
      <Field label="Your name" name="name" autoComplete="name" required error={wrong} />
      <Field
        label="Email"
        name="username"
        type="email"
        autoComplete="username"
        value={props.email}
        readOnly
      />
      <Field
        label="Password"
        name="password"
        type="password"
        autoComplete="new-password"
        required
        minLength={10}
        hint="At least 10 characters."
        error={wrong}
      />
      <Problem error={wrong} fields={['name', 'password']} />
      <Submit pending={props.pending} done={props.done}>
        Create account and join
      </Submit>
      <OtherAccounts
        token={props.token}
        disabled={props.pending || props.done}
        failed={setError}
        name={() => {
          const field = element.current?.elements.namedItem('name')
          return field instanceof HTMLInputElement && field.reportValidity() ? field.value : ''
        }}
      />
    </form>
  )
}

/** Google, GitHub and others, instead of a password. The name is still the one that is typed in. */
function OtherAccounts(props: {
  token: string
  disabled: boolean
  /** Empty if it is missing. Then the field says so. */
  name: () => string
  failed: (error: unknown) => void
}) {
  const providers = api.useQuery('get', '/sign-in/providers')
  const join = useMutation({
    mutationFn: async ({ provider, name }: { provider: string; name: string }) => {
      const body = { token: props.token, provider, name }
      const { url } = (await client.POST('/sign-in/invite/with', { body })).data!
      keepNext('?next=/projects')
      openLoginPage(url)
    },
    onMutate: () => props.failed(undefined),
    onError: props.failed,
  })
  return providers.data?.items.map(({ id, name }) => (
    <Button
      key={id}
      look="plain"
      disabled={props.disabled || join.isPending}
      onClick={() => {
        const typed = props.name()
        if (typed) join.mutate({ provider: id, name: typed })
      }}
    >
      Join with {name}
    </Button>
  ))
}
