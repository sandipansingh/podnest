import { useMutation, useQuery } from '@tanstack/react-query'
import { useState } from 'react'
import { client } from '../../api/client'
import type { Passkey } from '../../api/schema'
import { Button, Empty, Field, Load } from '../../ui'
import { Confirm } from '../../ui/changes'
import { focus } from '../../ui/fields'
import { Row } from '../../ui/Table'
import { closeUndo } from '../../ui/undo'
import { readAll, useRefresh } from '../projects/data'
import { hasPasskeys, makePasskey } from '../sign-in/passkey'
import { FormWindow, List, Section, When } from '../teams/parts'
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
      about={
        hasPasskeys()
          ? 'Sign in with your finger, your face or the PIN of your device.'
          : 'Your browser cannot use passkeys at this address.'
      }
      actions={
        hasPasskeys() && (
          <Button look="plain" onClick={() => setAdding(true)}>
            Add passkey
          </Button>
        )
      }
    >
      {adding && <NewPasskey close={() => setAdding(false)} />}
      <Load query={passkeys}>
        {(items) =>
          items.length === 0 ? (
            <Empty>You have no passkeys yet.</Empty>
          ) : (
            <List>
              {items.map((passkey) => (
                <One key={passkey.id} passkey={passkey} />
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
    <FormWindow
      title="Add a passkey"
      action="Continue"
      pending={add.isPending}
      error={add.error}
      fields={['name']}
      send={(form) => add.mutate(String(form.get('name') ?? ''))}
      close={close}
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
    </FormWindow>
  )
}

function One({ passkey }: { passkey: Passkey }) {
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
    <Row
      title={name}
      about={
        used ? (
          <>
            Last used <When at={used} />
          </>
        ) : (
          'Not used yet'
        )
      }
    >
      <Button look="danger-soft" aria-label={`Remove ${name}`} onClick={() => setAsking(true)}>
        Remove
      </Button>
      {asking && (
        <Confirm
          look="danger"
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
    </Row>
  )
}
