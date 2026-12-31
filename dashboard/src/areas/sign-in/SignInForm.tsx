import { useMutation } from '@tanstack/react-query'
import { Building2, ChevronRight, Fingerprint } from 'lucide-react'
import { type ReactNode, useState } from 'react'
import { api, codeOf } from '../../api/client'
import { Button, buttonLook, Field, Load, Problem } from '../../ui'
import { focus } from '../../ui/fields'
import { keepNext } from './next'
import { hasPasskeys, signInWithPasskey } from './passkey'

type Props = {
  /** The person who has to sign in again. Anyone may sign in without it. */
  email?: string
  /** Where to go after the company login, such as `?next=/projects`. */
  search: string
  /** For the second step, from an account that was right but needs a code too. */
  ticket?: string
  /** Gets the ID of the person. */
  done: (userId: string) => void
}

/** Every way to sign in: a password and maybe a code, a passkey, or the company login. */
export function SignInForm({ email, search, ticket: given, done }: Props) {
  const [ticket, setTicket] = useState(given)
  if (ticket) return <Code ticket={ticket} done={done} again={() => setTicket(undefined)} />
  return <FirstStep email={email} search={search} done={done} needsCode={setTicket} />
}

function FirstStep({
  email,
  search,
  done,
  needsCode,
}: Props & { needsCode: (ticket: string) => void }) {
  const [company, setCompany] = useState<string>()
  // `gcTime` forgets the password as soon as this is closed.
  const signIn = api.useMutation('post', '/sign-in', {
    gcTime: 0,
    onSuccess: (answer) => ('ticket' in answer ? needsCode(answer.ticket) : done(answer.user_id)),
    onError: (error, { body }) => {
      if (codeOf(error) === 'company_login_needed') setCompany(body.email)
    },
  })
  const passkey = useMutation({
    mutationFn: signInWithPasskey,
    onMutate: () => signIn.reset(),
    onSuccess: done,
  })
  const pending = signIn.isPending || passkey.isPending
  return (
    <form
      className="flex flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        const form = new FormData(event.currentTarget)
        const text = (name: string) => String(form.get(name) ?? '')
        setCompany(undefined)
        passkey.reset()
        signIn.mutate({ body: { email: text('email'), password: text('password') } })
      }}
    >
      <Field
        label="Email"
        name="email"
        type="email"
        autoComplete="username"
        placeholder="you@example.com"
        required
        defaultValue={email}
        readOnly={email !== undefined}
      />
      <Field
        label="Password"
        name="password"
        type="password"
        autoComplete="current-password"
        required
      />
      <Problem error={signIn.error ?? passkey.error} />
      <Button type="submit" disabled={pending} className="h-10">
        Sign in
        <ChevronRight size={16} />
      </Button>
      <div className="flex items-center gap-4 text-muted before:h-px before:flex-1 before:bg-line after:h-px after:flex-1 after:bg-line">
        or
      </div>
      {company === undefined ? (
        <div className="grid gap-2 sm:grid-flow-col sm:auto-cols-fr">
          {hasPasskeys() && (
            <Button
              look="plain"
              className="h-10"
              disabled={pending}
              onClick={() => passkey.mutate()}
            >
              <Fingerprint size={16} />
              Use a passkey
            </Button>
          )}
          <Button
            look="plain"
            className="h-10 whitespace-nowrap"
            disabled={pending}
            onClick={(event) => {
              const field = event.currentTarget.form?.elements.namedItem('email')
              if (field instanceof HTMLInputElement && field.reportValidity())
                setCompany(field.value)
            }}
          >
            <Building2 size={16} />
            Use company login
          </Button>
        </div>
      ) : (
        <Companies email={company} search={search} close={() => setCompany(undefined)} />
      )}
      <Providers search={search} />
    </form>
  )
}

/** Google, GitHub and others. Without them, or if they cannot be read, there is nothing to show. */
function Providers({ search }: { search: string }) {
  const providers = api.useQuery('get', '/sign-in/providers')
  return providers.data?.items.map(({ id, name }) => (
    <a
      key={id}
      href={`/api/v1/sign-in/with/${encodeURIComponent(id)}/start`}
      onClick={() => keepNext(search)}
      className={`${buttonLook('plain')} h-10`}
    >
      Continue with {name}
    </a>
  ))
}

function Companies(props: { email: string; search: string; close: () => void }) {
  const { email, search, close } = props
  const found = api.useQuery('get', '/sso/find', { params: { query: { email } } })
  return (
    <section aria-label="Company login" className="flex flex-col gap-3">
      <Load query={found}>
        {(items): ReactNode => (
          <>
            {items.length === 0 && (
              <output>There is no company login for {email}. Check the email.</output>
            )}
            {items.map(({ id, name }) => (
              <a
                key={id}
                ref={items.length === 1 ? focus : undefined}
                href={`/api/v1/sso/${encodeURIComponent(id)}/start`}
                onClick={() => keepNext(search)}
                className={`${buttonLook('plain')} min-h-10 wrap-anywhere`}
              >
                Continue with {name}
              </a>
            ))}
          </>
        )}
      </Load>
      <Button look="plain" onClick={close}>
        Use another email
      </Button>
    </section>
  )
}

function Code(props: { ticket: string; done: (userId: string) => void; again: () => void }) {
  const check = api.useMutation('post', '/sign-in/two-factor', {
    gcTime: 0,
    onSuccess: (answer) => props.done(answer.user_id),
  })
  return (
    <form
      className="flex flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        const code = String(new FormData(event.currentTarget).get('code') ?? '').trim()
        check.mutate({ body: { ticket: props.ticket, code } })
      }}
    >
      <Field
        ref={focus}
        label="Two-factor code"
        name="code"
        autoComplete="one-time-code"
        autoCapitalize="none"
        spellCheck={false}
        required
        hint="From your authenticator app. Without your phone, use one of your recovery codes."
      />
      <Problem error={check.error} />
      <Button type="submit" disabled={check.isPending}>
        Continue
      </Button>
      <Button look="plain" onClick={props.again}>
        Start again
      </Button>
    </form>
  )
}
