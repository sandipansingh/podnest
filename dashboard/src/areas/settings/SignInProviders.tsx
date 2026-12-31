import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Provider, SignInProviderSettings } from '../../api/schema'
import { Button, Load, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { ProviderFields } from '../connections/ProviderFields'
import { useRefresh } from '../projects/data'
import { Copy, List } from '../teams/parts'
import { type Entered, returnAddress, signInKinds, startsAt, toSend } from './sign-in-providers'

/** Which accounts, such as Google and GitHub, people of this install can sign in with. */
export function SignInProviders({ domain }: { domain?: string | null }) {
  const known = api.useQuery('get', '/providers')
  const saved = api.useQuery('get', '/sign-in-providers')
  if (!domain) {
    return (
      <p className="text-muted">Signing in with other accounts needs a domain for the dashboard.</p>
    )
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
                  <Row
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

function Row({ provider, saved, domain }: RowProps) {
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
    <li className="flex flex-col gap-4 px-4 py-3">
      <div className="flex flex-wrap items-center gap-2">
        <div className="min-w-0 flex-1 basis-48">
          <h3 className="font-medium">{name}</h3>
          <p className="text-muted">
            {saved ? 'On' : 'Off'}
            {provider.experimental && ', experimental: not tried with a real account yet'}
          </p>
        </div>
        {mayEdit && open !== 'fields' && (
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
      </div>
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
    </li>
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
    <form
      aria-label={name}
      className="flex max-w-xl flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        save.mutate({ params: { path: { provider: id } }, body: { settings } })
      }}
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
      <Problem error={save.error} fields={fields.map((field) => field.id)} />
      <div className="flex flex-wrap gap-2">
        <Button type="submit" disabled={save.isPending}>
          {saved ? 'Save' : 'Switch on'}
        </Button>
        <Button look="plain" onClick={close}>
          Cancel
        </Button>
      </div>
    </form>
  )
}
