import { api } from '../../api/client'
import { Button, Field, Problem } from '../../ui'
import { SignedOutFrame } from '../../ui/SignedOutFrame'
import { nextPage } from './next'

export default function SignIn() {
  const signIn = api.useMutation('post', '/sign-in', {
    // A full load: the next page may not be one of the dashboard, and nothing of the time before
    // stays in memory.
    onSuccess: () => window.location.replace(nextPage(window.location.search)),
  })
  return (
    <SignedOutFrame title="Sign in">
      <form
        className="flex flex-col gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          const form = new FormData(event.currentTarget)
          const text = (name: string) => String(form.get(name) ?? '')
          signIn.mutate({ body: { email: text('email'), password: text('password') } })
        }}
      >
        <Field label="Email" name="email" type="email" autoComplete="username" required />
        <Field
          label="Password"
          name="password"
          type="password"
          autoComplete="current-password"
          required
        />
        <Problem error={signIn.error} />
        <Button type="submit" disabled={signIn.isPending}>
          Sign in
        </Button>
      </form>
    </SignedOutFrame>
  )
}
