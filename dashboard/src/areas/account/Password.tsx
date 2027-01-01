import { useState } from 'react'
import { api } from '../../api/client'
import type { Me } from '../../api/schema'
import { Button, Field } from '../../ui'
import { focus } from '../../ui/fields'
import { Row } from '../../ui/Table'
import { useRefresh } from '../projects/data'
import { FormWindow } from '../teams/parts'

export function Password({ me }: { me: Me }) {
  const refresh = useRefresh()
  const [open, setOpen] = useState(false)
  const [changed, setChanged] = useState(false)
  const change = api.useMutation('post', '/me/password', {
    gcTime: 0,
    onSuccess: async () => {
      setOpen(false)
      setChanged(true)
      // Forgets both passwords.
      change.reset()
      await refresh()
    },
  })
  return (
    <Row
      title="Password"
      about={
        <output>
          {changed ? 'Your password was changed.' : 'For signing in with your email.'}
        </output>
      }
    >
      <Button
        look="plain"
        onClick={() => {
          setChanged(false)
          setOpen(true)
        }}
      >
        Change password
      </Button>
      {open && (
        <FormWindow
          title="Change your password"
          action="Save new password"
          pending={change.isPending}
          error={change.error}
          fields={['current', 'new']}
          send={(form) => {
            const text = (name: string) => String(form.get(name) ?? '')
            change.mutate({ body: { current: text('current'), new: text('new') } })
          }}
          close={() => {
            change.reset()
            setOpen(false)
          }}
        >
          {/* So that a password manager knows whose password it is. */}
          <input type="email" autoComplete="username" value={me.email} readOnly hidden />
          <Field
            ref={focus}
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
        </FormWindow>
      )}
    </Row>
  )
}
