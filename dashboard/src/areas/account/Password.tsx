import { useRef, useState } from 'react'
import { api } from '../../api/client'
import type { Me } from '../../api/schema'
import { Button, Field, Problem } from '../../ui'
import { useRefresh } from '../projects/data'
import { Section } from '../teams/parts'

export function Password({ me }: { me: Me }) {
  const form = useRef<HTMLFormElement>(null)
  const refresh = useRefresh()
  const [changed, setChanged] = useState(false)
  const change = api.useMutation('post', '/me/password', {
    gcTime: 0,
    onSuccess: async () => {
      form.current?.reset()
      setChanged(true)
      // Forgets both passwords.
      change.reset()
      await refresh()
    },
  })
  return (
    <Section title="Password">
      <form
        ref={form}
        className="flex max-w-sm flex-col gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          const given = new FormData(event.currentTarget)
          const text = (name: string) => String(given.get(name) ?? '')
          setChanged(false)
          change.mutate({ body: { current: text('current'), new: text('new') } })
        }}
      >
        {/* So that a password manager knows whose password it is. */}
        <input type="email" autoComplete="username" value={me.email} readOnly hidden />
        <Field
          label="Current password"
          name="current"
          type="password"
          autoComplete="current-password"
          required
          error={change.error}
        />
        <Field
          label="New password"
          name="new"
          type="password"
          autoComplete="new-password"
          required
          minLength={10}
          hint="At least 10 characters. It signs you out everywhere else."
          error={change.error}
        />
        <Problem error={change.error} fields={['current', 'new']} />
        <Button type="submit" className="self-start" disabled={change.isPending}>
          Change password
        </Button>
        <output>{changed && 'Your password was changed.'}</output>
      </form>
    </Section>
  )
}
