import { useState } from 'react'
import { api } from '../../api/client'
import type { OtherKey, ServerDetails } from '../../api/schema'
import { Button, Panel, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm } from '../../ui/changes'
import { Check, TextArea } from '../../ui/fields'
import { formOf } from '../projects/settings'
import { useRefreshServers } from './data'
import { otherKeyOf } from './server'

/** Podnest signs in with another key from now on, such as after the old one leaked. */
export function ChangeKey({ server }: { server: ServerDetails }) {
  const refresh = useRefreshServers()
  const [asked, ask] = useState<OtherKey>()
  const [own, setOwn] = useState(false)
  // `gcTime` forgets the typed secret when the form is closed.
  const change = api.useMutation('post', '/servers/{id}/change-key', {
    gcTime: 0,
    onSuccess: refresh,
    onSettled: () => ask(undefined),
  })
  const { error } = change
  return (
    <Section
      title="Key of Podnest"
      about="Podnest signs in to this server with its own SSH key. Change it if somebody else may have it."
    >
      <Panel>
        <form
          key={change.data ? 'done' : 'new'}
          className="flex flex-col gap-5"
          onSubmit={(event) => {
            event.preventDefault()
            ask(otherKeyOf(formOf(event.currentTarget)))
          }}
        >
          <p className="font-mono text-[13px] break-all text-muted">{server.public_key}</p>
          {server.next_public_key && (
            <output>
              {server.checking
                ? 'The new key is being tried…'
                : 'A new key waits. Podnest tries it at the next check of this server.'}
            </output>
          )}
          <Check
            label="Use a key that I have"
            name="own"
            checked={own}
            onChange={(event) => setOwn(event.target.checked)}
            hint="Without it, Podnest makes a new one."
          />
          {own && (
            <TextArea
              label="Private key"
              name="private_key"
              required
              hint="In OpenSSH's format, without a password. It is saved encrypted and never shown again."
              error={error}
            />
          )}
          <Check
            label="Take the old key off the server"
            name="remove_old"
            hint="Do this if the old key leaked. Leave it if you or other programs sign in with it."
          />
          <Problem error={error} fields={own ? ['private_key'] : []} />
          <Button
            type="submit"
            look="plain"
            disabled={change.isPending || server.checking}
            className="self-start"
          >
            Change key
          </Button>
        </form>
      </Panel>
      {asked && (
        <Confirm
          look={asked.remove_old ? 'warn' : 'main'}
          title={`Change the key for ${server.name}?`}
          action="Change key"
          pending={change.isPending}
          onConfirm={() => change.mutate({ params: { path: { id: server.id } }, body: asked })}
          close={() => ask(undefined)}
        >
          <p>
            Podnest puts the new key on the server, signs in with it once, and only then uses it. If
            that fails, the old key stays. A deploy that runs there right now can fail.
          </p>
          <p>
            {asked.remove_old
              ? 'Then it takes the old key off the server. Whoever else signs in with it there cannot do so any more.'
              : 'The old key stays on the server and still opens it.'}
          </p>
        </Confirm>
      )}
    </Section>
  )
}
