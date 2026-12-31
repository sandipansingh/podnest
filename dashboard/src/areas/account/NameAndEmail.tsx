import { useMutation } from '@tanstack/react-query'
import { useState } from 'react'
import { api, client } from '../../api/client'
import type { Me } from '../../api/schema'
import { Button, Field } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { focus } from '../../ui/fields'
import { Row } from '../../ui/Table'
import { closeUndo } from '../../ui/undo'
import { useRefresh } from '../projects/data'
import { FormWindow } from '../teams/parts'
import { useAgain } from './again'

export function Name({ me }: { me: Me }) {
  const refresh = useRefresh()
  const [open, setOpen] = useState(false)
  const change = api.useMutation('patch', '/me', {
    onSuccess: async (answer) => {
      offerUndo('Your name was changed.', answer)
      setOpen(false)
      await refresh()
    },
  })
  const close = () => {
    change.reset()
    setOpen(false)
  }
  return (
    <Row title="Name" about={me.name}>
      <Button look="plain" onClick={() => setOpen(true)}>
        Change name
      </Button>
      {open && (
        <FormWindow
          title="Change your name"
          action="Save"
          pending={change.isPending}
          error={change.error}
          fields={['name']}
          send={(form) => change.mutate({ body: { name: String(form.get('name') ?? '') } })}
          close={close}
        >
          <Field
            ref={focus}
            label="Name"
            name="name"
            autoComplete="name"
            defaultValue={me.name}
            required
            hint="Everyone in your teams sees it."
            error={change.error}
          />
        </FormWindow>
      )}
    </Row>
  )
}

export function Email({ me }: { me: Me }) {
  const [open, setOpen] = useState(false)
  const [changed, setChanged] = useState(false)
  return (
    <Row
      title="Email"
      about={
        <output className="wrap-anywhere">
          {changed ? `Your email was changed to ${me.email}.` : me.email}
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
        Change email
      </Button>
      {open && (
        <NewEmail
          done={() => {
            setOpen(false)
            setChanged(true)
          }}
          close={() => setOpen(false)}
        />
      )}
    </Row>
  )
}

/** Asks for the address first, and then for the code that was sent there. */
function NewEmail({ done, close }: { done: () => void; close: () => void }) {
  const [asked, setAsked] = useState<{ email: string; ticket: string }>()
  const again = useAgain()
  const refresh = useRefresh()
  const ask = useMutation({
    mutationFn: async (email: string) => {
      const { data } = await again(() => client.POST('/me/email', { body: { email } }))
      if (!data || !('ticket' in data)) throw new Error('No code was sent. Try again.')
      return { email, ticket: data.ticket }
    },
    onSuccess: setAsked,
  })
  const confirm = api.useMutation('post', '/me/email/confirm', {
    gcTime: 0,
    onSuccess: async () => {
      closeUndo()
      await refresh()
      done()
    },
  })
  if (!asked)
    return (
      <FormWindow
        title="Change your email"
        action="Send a code"
        pending={ask.isPending}
        error={ask.error}
        fields={['email']}
        send={(form) => ask.mutate(String(form.get('email') ?? '').trim())}
        close={close}
      >
        <Field
          ref={focus}
          label="New email"
          name="email"
          type="email"
          autoComplete="email"
          required
          hint="We send a code there, to see that it is yours. You sign in with it afterwards."
          error={ask.error}
        />
      </FormWindow>
    )
  return (
    <FormWindow
      // A new form, or the address stays in the field for the code.
      key="code"
      title="Enter the code"
      action="Change email"
      pending={confirm.isPending}
      error={confirm.error}
      fields={['code']}
      send={(form) =>
        confirm.mutate({ body: { ticket: asked.ticket, code: String(form.get('code') ?? '') } })
      }
      close={close}
    >
      <p className="wrap-anywhere text-muted">
        We sent an email to {asked.email}. Nothing there? Look in the spam folder.
      </p>
      <Field
        ref={focus}
        label="Code"
        name="code"
        autoComplete="one-time-code"
        autoCapitalize="characters"
        spellCheck={false}
        placeholder="ABCD-2345"
        required
        hint="It works for 15 minutes."
        error={confirm.error}
      />
    </FormWindow>
  )
}
