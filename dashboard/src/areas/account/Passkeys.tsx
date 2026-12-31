import { useMutation, useQuery } from '@tanstack/react-query'
import { useState } from 'react'
import { client } from '../../api/client'
import type { Passkey } from '../../api/schema'
import { Button, Empty, Field, Load, Problem } from '../../ui'
import { Confirm } from '../../ui/changes'
import { focus } from '../../ui/fields'
import { closeUndo } from '../../ui/undo'
import { readAll, useRefresh } from '../projects/data'
import { hasPasskeys, makePasskey } from '../sign-in/passkey'
import { day, List, Section } from '../teams/parts'
import { useAgain } from './again'

export function Passkeys() {
  const [adding, setAdding] = useState(false)
  const passkeys = useQuery({
    queryKey: ['get', '/me/passkeys', 'all'],
    queryFn: () =>
      readAll(async (after) => {
        const query = { limit: 100, after }
        const { data } = await client.GET('/me/passkeys', { params: { query } })
        return data!
      }),
  })
  return (
    <Section
      title="Passkeys"
      actions={
        hasPasskeys() &&
        !adding && (
          <Button look="plain" onClick={() => setAdding(true)}>
            Add passkey
          </Button>
        )
      }
    >
      <p className="text-muted">
        Sign in with your finger, your face or the PIN of your device, without a password.
        {!hasPasskeys() && ' Your browser cannot use passkeys at this address.'}
      </p>
      {adding && <NewPasskey close={() => setAdding(false)} />}
      <Load query={passkeys}>
        {(items) =>
          items.length === 0 ? (
            <Empty>You have no passkeys yet.</Empty>
          ) : (
            <List>
              {items.map((passkey) => (
                <Row key={passkey.id} passkey={passkey} />
              ))}
            </List>
          )
        }
      </Load>
    </Section>
  )
}

function NewPasskey({ close }: { close: () => void }) {
  const refresh = useRefresh()
  const again = useAgain()
  const add = useMutation({
    mutationFn: async (name: string) => {
      const { id, options } = (await again(() => client.POST('/me/passkeys/start'))).data!
      const credential = await makePasskey(options)
      await again(() =>
        client.POST('/me/passkeys', { body: { challenge_id: id, name, credential } }),
      )
    },
    onSuccess: async () => {
      closeUndo()
      await refresh()
      close()
    },
  })
  return (
    <form
      className="flex max-w-sm flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        add.mutate(String(new FormData(event.currentTarget).get('name') ?? ''))
      }}
    >
      <Field
        ref={focus}
        label="Name"
        name="name"
        required
        maxLength={100}
        placeholder="My phone"
        hint="So that you know later which one it is."
        error={add.error}
      />
      <Problem error={add.error} fields={['name']} />
      <div className="flex flex-wrap gap-2">
        <Button type="submit" disabled={add.isPending}>
          Continue
        </Button>
        <Button look="plain" onClick={close}>
          Cancel
        </Button>
      </div>
    </form>
  )
}

function Row({ passkey }: { passkey: Passkey }) {
  const { id, name, last_used_at: used } = passkey
  const [asking, setAsking] = useState(false)
  const refresh = useRefresh()
  const again = useAgain()
  const remove = useMutation({
    mutationFn: () => again(() => client.DELETE('/me/passkeys/{id}', { params: { path: { id } } })),
    onSuccess: async () => {
      closeUndo()
      await refresh()
    },
  })
  return (
    <li className="flex flex-wrap items-center gap-2 px-4 py-3">
      <div className="min-w-0 flex-1 basis-48">
        <p className="break-words">{name}</p>
        <p className="text-muted">{used ? `Last used on ${day(used)}` : 'Not used yet'}</p>
      </div>
      <Button look="plain" aria-label={`Remove ${name}`} onClick={() => setAsking(true)}>
        Remove
      </Button>
      {asking && (
        <Confirm
          title={`Remove the passkey ${name}?`}
          action="Remove passkey"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate()}
          close={() => {
            remove.reset()
            setAsking(false)
          }}
        >
          <p>You cannot sign in with it any more. This cannot be undone.</p>
        </Confirm>
      )}
    </li>
  )
}
