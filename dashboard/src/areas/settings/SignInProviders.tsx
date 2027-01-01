import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Provider, SignInProviderSettings } from '../../api/schema'
import { Button, Empty, Load, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm, offerUndo } from '../../ui/changes'
import { Status } from '../../ui/Status'
import { type Column, Table } from '../../ui/Table'
import { Tile } from '../../ui/Tile'
import { Window } from '../../ui/Window'
import { ProviderFields } from '../connections/ProviderFields'
import { useRefresh } from '../projects/data'
import { Copy } from '../teams/parts'
import { AccountMail } from './AccountMail'
import { isForbidden, OnlyFirstTeam, Page } from './Page'
import { SignInLength } from './SignInLength'
import { type Entered, returnAddress, signInKinds, startsAt, toSend } from './sign-in-providers'
import { DashboardAddresses } from './DashboardAddresses'

type One = { provider: Provider; saved: SignInProviderSettings | undefined }

const columns: Column<One>[] = [
  {
    title: 'Account',
    cell: ({ provider }) => (
      <span className="flex items-center gap-3 wrap-normal">
        <span className="max-md:hidden">
          <Tile of={[provider.id]} name={provider.name} size="small" />
        </span>
        {provider.name}
      </span>
    ),
  },
  {
    title: 'Status',
    cell: ({ saved }) => <Status look={saved ? 'live' : 'asleep'}>{saved ? 'On' : 'Off'}</Status>,
  },
  {
    title: 'Tried',
    wideOnly: true,
    cell: ({ provider }) => (
      <span className="text-muted">
        {provider.experimental ? 'Experimental' : 'With a real account'}
      </span>
    ),
  },
]

/** Which accounts, such as Google and GitHub, people of this install can sign in with. */
export default function SignInProviders() {
  const settings = api.useQuery('get', '/settings')
  return (
    <Page>
      {isForbidden(settings.error) ? (
        <OnlyFirstTeam />
      ) : (
        <>
          <Section
            title="Sign-in with other accounts"
            about="People can sign in with these accounts after they have connected them on their account page. Experimental means that Podnest was not tried with a real account there yet."
          >
            <Load query={settings}>
              {({ dashboard_domain: domain }) =>
                domain ? (
                  <Providers domain={domain} />
                ) : (
                  <Empty>Signing in with other accounts needs a domain for the dashboard.</Empty>
                )
              }
            </Load>
          </Section>
          <AccountMail />
          <SignInLength />
          <DashboardAddresses />
        </>
      )}
    </Page>
  )
}

function Providers({ domain }: { domain: string }) {
  const known = api.useQuery('get', '/providers')
  const switchedOn = api.useQuery('get', '/sign-in-providers')
  // Whoever chooses the provider decides who comes in, so the server wants every right for it.
  const mayEdit = useCan()('*')
  const [open, setOpen] = useState<Open>()
  const close = () => setOpen(undefined)
  return (
    <Load query={known}>
      {({ items }) => (
        <Load query={switchedOn}>
          {({ items: on }) => {
            const rows: One[] = signInKinds(items).map((provider) => ({
              provider,
              saved: on.find((one) => one.provider === provider.id),
            }))
            const chosen = rows.find(({ provider }) => provider.id === open?.id)
            return (
              <>
                <Table
                  label="Accounts"
                  empty="There are no accounts to sign in with."
                  rows={rows}
                  id={({ provider }) => provider.id}
                  columns={
                    mayEdit
                      ? [
                          ...columns,
                          { title: 'Actions', right: true, cell: (one) => buttons(one, setOpen) },
                        ]
                      : columns
                  }
                />
                {chosen && open?.what === 'fields' && (
                  <Fields {...chosen} domain={domain} close={close} />
                )}
                {chosen && open?.what === 'off' && (
                  <SwitchOff provider={chosen.provider} close={close} />
                )}
              </>
            )
          }}
        </Load>
      )}
    </Load>
  )
}

type Open = { id: string; what: 'fields' | 'off' }

/** `Set up` always shows, as it is the main thing to do here. The others wait for the pointer. */
function buttons({ provider: { id, name }, saved }: One, open: (open: Open) => void) {
  if (!saved)
    return (
      <Button
        look="plain"
        aria-label={`Set up ${name}`}
        onClick={() => open({ id, what: 'fields' })}
      >
        Set up
      </Button>
    )
  return (
    <span className="flex justify-end gap-2 whitespace-nowrap group-focus-within:opacity-100 group-hover:opacity-100 max-md:flex-col md:pointer-fine:opacity-0">
      <Button
        look="plain"
        aria-label={`Change ${name}`}
        onClick={() => open({ id, what: 'fields' })}
      >
        Change
      </Button>
      <Button
        look="warn-soft"
        aria-label={`Switch ${name} off`}
        onClick={() => open({ id, what: 'off' })}
      >
        Switch off
      </Button>
    </span>
  )
}

function SwitchOff({ provider: { id, name }, close }: { provider: Provider; close: () => void }) {
  const refresh = useRefresh()
  const remove = api.useMutation('delete', '/sign-in-providers/{provider}', {
    onSuccess: async (answer) => {
      offerUndo(`Signing in with ${name} was switched off.`, answer)
      close()
      await refresh()
    },
  })
  return (
    <Confirm
      look="warn"
      title={`Switch off signing in with ${name}?`}
      action="Switch off"
      pending={remove.isPending}
      error={remove.error}
      onConfirm={() => remove.mutate({ params: { path: { provider: id } } })}
      close={close}
    >
      <p>
        Nobody can sign in with {name} any more. People who only have this account cannot sign in at
        all.
      </p>
    </Confirm>
  )
}

function Fields({ provider, saved, domain, close }: One & { domain: string; close: () => void }) {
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
    <Window title={`Sign in with ${name}`} wide close={close}>
      <form
        aria-label={name}
        className="flex flex-col gap-5"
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
        <div className="flex flex-wrap justify-end gap-2">
          <Button look="plain" onClick={close}>
            Cancel
          </Button>
          <Button type="submit" disabled={save.isPending}>
            {saved ? 'Save' : 'Switch on'}
          </Button>
        </div>
      </form>
    </Window>
  )
}
