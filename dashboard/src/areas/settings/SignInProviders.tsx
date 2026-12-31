import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Provider, SignInProviderSettings } from '../../api/schema'
import { Button, Empty, Load } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { Status } from '../../ui/Status'
import { Row } from '../../ui/Table'
import { Tile } from '../../ui/Tile'
import { ProviderFields } from '../connections/ProviderFields'
import { useRefresh } from '../projects/data'
import { Copy, FormWindow, List, Named } from '../teams/parts'
import { type Entered, returnAddress, signInKinds, startsAt, toSend } from './sign-in-providers'

/** Which accounts, such as Google and GitHub, people of this install can sign in with. */
export function SignInProviders({ domain }: { domain?: string | null }) {
  const known = api.useQuery('get', '/providers')
  const saved = api.useQuery('get', '/sign-in-providers')
  if (!domain) {
    return <Empty>Signing in with other accounts needs a domain for the dashboard.</Empty>
  }
  return (
    <>
      <p className="text-muted">
        People can sign in with these accounts after they have connected them on their account page.
      </p>
      <Load query={known}>
        {({ items }) => (
          <Load query={saved}>
            {({ items: on }) => (
              <List>
                {signInKinds(items).map((provider) => (
                  <One
                    key={provider.id}
                    provider={provider}
                    saved={on.find((one) => one.provider === provider.id)}
                    domain={domain}
                  />
                ))}
              </List>
            )}
          </Load>
        )}
      </Load>
    </>
  )
}

type RowProps = { provider: Provider; saved?: SignInProviderSettings; domain: string }

function One({ provider, saved, domain }: RowProps) {
  const { id, name } = provider
  // Whoever chooses the provider decides who comes in, so the server wants every right for it.
  const mayEdit = useCan()('*')
  const [open, setOpen] = useState<'fields' | 'off'>()
  const refresh = useRefresh()
  const remove = api.useMutation('delete', '/sign-in-providers/{provider}', {
    onSuccess: async (answer) => {
      offerUndo(`Signing in with ${name} was switched off.`, answer)
      setOpen(undefined)
      await refresh()
    },
  })
  return (
    <Row
      title={
        <Named
          icon={<Tile of={[id]} name={name} size="small" />}
          about={provider.experimental && 'Experimental: not tried with a real account yet'}
        >
          <span className="flex flex-wrap items-center gap-x-3 gap-y-1">
            {name}
            <Status look={saved ? 'live' : 'asleep'}>{saved ? 'On' : 'Off'}</Status>
          </span>
        </Named>
      }
    >
      {mayEdit && (
        <Button
          look="plain"
          aria-label={saved ? `Change ${name}` : `Set up ${name}`}
          onClick={() => setOpen('fields')}
        >
          {saved ? 'Change' : 'Set up'}
        </Button>
      )}
      {mayEdit && saved && (
        <Button look="plain" aria-label={`Switch ${name} off`} onClick={() => setOpen('off')}>
          Switch off
        </Button>
      )}
      {open === 'fields' && (
        <Fields
          provider={provider}
          saved={saved}
          domain={domain}
          close={() => setOpen(undefined)}
        />
      )}
      {open === 'off' && (
        <Confirm
          title={`Switch off signing in with ${name}?`}
          action="Switch off"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params: { path: { provider: id } } })}
          close={() => {
            remove.reset()
            setOpen(undefined)
          }}
        >
          <p>
            Nobody can sign in with {name} any more. People who only have this account cannot sign
            in at all.
          </p>
        </Confirm>
      )}
    </Row>
  )
}

function Fields({ provider, saved, domain, close }: RowProps & { close: () => void }) {
  const { id, name, fields } = provider
  const [values, setValues] = useState<Entered>(() => startsAt(fields, saved))
  const refresh = useRefresh()
  // `gcTime` forgets the secret as soon as this is closed.
  const save = api.useMutation('put', '/sign-in-providers/{provider}', {
    gcTime: 0,
    onSuccess: async (answer) => {
      offerUndo(`Signing in with ${name} was saved.`, answer)
      close()
      await refresh()
    },
  })
  const { settings, moved } = toSend(fields, values, saved)
  return (
    <FormWindow
      title={`Sign-in with ${name}`}
      action={saved ? 'Save' : 'Switch on'}
      wide
      pending={save.isPending}
      error={save.error}
      fields={fields.map((field) => field.id)}
      send={() => save.mutate({ params: { path: { provider: id } }, body: { settings } })}
      close={close}
    >
      <Copy
        label={`Return address, to enter at ${name}`}
        text={saved?.callback_url ?? returnAddress(domain, id)}
      />
      <ProviderFields
        fields={fields}
        values={values}
        change={setValues}
        error={save.error}
        saved={saved && fields.filter((field) => field.secret).map((field) => field.id)}
        again={moved}
      />
      {moved && <p>Everyone has to connect their {name} account again after this change.</p>}
    </FormWindow>
  )
}
