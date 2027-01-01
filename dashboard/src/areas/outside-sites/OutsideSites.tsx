import { Plus } from 'lucide-react'
import { useState } from 'react'
import { api, codeOf } from '../../api/client'
import type { OutsideSite } from '../../api/schema'
import { Button, Empty, Field, Load, Problem, Screen } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { Check, focus, Select } from '../../ui/fields'
import { Status } from '../../ui/Status'
import { type Column, Table } from '../../ui/Table'
import { useRefresh } from '../projects/data'
import { FormWindow } from '../teams/parts'
import { addressOf, portOf, stateOf } from './words'

const columns: Column<OutsideSite>[] = [
  {
    title: 'Name',
    cell: ({ name, host, active }) => (
      <>
        {name}
        <span className="block font-normal wrap-anywhere text-muted">
          {active ? (
            <a
              href={`https://${host}`}
              target="_blank"
              rel="noreferrer"
              className="underline-offset-4 hover:underline"
            >
              {host}
            </a>
          ) : (
            host
          )}
        </span>
      </>
    ),
  },
  {
    title: 'Leads to',
    wideOnly: true,
    cell: (site) => <span className="font-mono text-[13px]">{addressOf(site)}</span>,
  },
  {
    title: 'Who gets in',
    wideOnly: true,
    cell: ({ login_gate }) => (login_gate ? 'Your team' : 'Everyone'),
  },
  {
    title: 'Status',
    cell: (site) => {
      const { look, word } = stateOf(site)
      return (
        <Status look={look} still>
          {word}
        </Status>
      )
    },
  },
]

type Open = { what: 'new' } | { what: 'change' | 'remove'; site: OutsideSite }

/** Domains for programs on other machines, such as Home Assistant at home. */
export default function OutsideSites() {
  const [open, setOpen] = useState<Open>()
  const close = () => setOpen(undefined)
  const sites = api.useQuery(
    'get',
    '/outside-sites',
    {},
    {
      retry: false,
      // Somebody waits for the DNS.
      refetchInterval: ({ state }) =>
        state.data?.items.some(({ active, problem }) => !active || problem) ? 5_000 : false,
    },
  )
  const notYours = ['forbidden', 'not_found'].includes(codeOf(sites.error) ?? '')
  return (
    <Screen
      title="Other programs"
      about="Give a program on another machine in your network a domain with HTTPS. Podnest does not run it, it only leads visitors there."
      actions={
        sites.data && (
          <Button onClick={() => setOpen({ what: 'new' })}>
            <Plus size={16} />
            Add a program
          </Button>
        )
      }
    >
      {notYours ? (
        <Empty>Only an Owner of this Podnest can see and change these.</Empty>
      ) : (
        <Load query={sites}>
          {({ items }) => (
            <>
              <Table
                label="Other programs"
                rows={items}
                id={({ id }) => id}
                empty="No program is here yet. Add one, such as Home Assistant at 192.168.1.20."
                columns={[
                  ...columns,
                  {
                    title: 'Actions',
                    right: true,
                    cell: (site) => (
                      <span className="flex justify-end gap-2 max-md:flex-col">
                        <Button
                          look="plain"
                          aria-label={`Change ${site.name}`}
                          onClick={() => setOpen({ what: 'change', site })}
                        >
                          Change
                        </Button>
                        <Button
                          look="danger-soft"
                          aria-label={`Remove ${site.name}`}
                          onClick={() => setOpen({ what: 'remove', site })}
                        >
                          Remove
                        </Button>
                      </span>
                    ),
                  },
                ]}
              />
              {items.map(
                ({ id, name, problem }) =>
                  problem && <Problem key={id} error={new Error(`${name}: ${problem}`)} />,
              )}
            </>
          )}
        </Load>
      )}
      {open?.what === 'new' && <Edit close={close} />}
      {open?.what === 'change' && <Edit site={open.site} close={close} />}
      {open?.what === 'remove' && <Remove site={open.site} close={close} />}
    </Screen>
  )
}

function Edit({ site, close }: { site?: OutsideSite; close: () => void }) {
  const refresh = useRefresh()
  const [gate, setGate] = useState(site?.login_gate ?? true)
  const create = api.useMutation('post', '/outside-sites', {
    onSuccess: async (answer, { body }) => {
      offerUndo(`${body.name} was added.`, answer)
      await refresh()
      close()
    },
  })
  const change = api.useMutation('patch', '/outside-sites/{id}', {
    onSuccess: async (answer) => {
      offerUndo(`${site?.name} was changed.`, answer)
      await refresh()
      close()
    },
  })
  const error = create.error ?? change.error
  const send = (form: FormData) => {
    const text = (name: string) => String(form.get(name) ?? '').trim()
    const body = {
      name: text('name'),
      scheme: text('scheme') === 'https' ? ('https' as const) : ('http' as const),
      address: text('address'),
      port: portOf(text('port')),
      login_gate: gate,
    }
    if (site) change.mutate({ params: { path: { id: site.id } }, body })
    else create.mutate({ body: { ...body, host: text('host') } })
  }
  const typing = { autoCapitalize: 'none', autoCorrect: 'off', spellCheck: false, error }
  return (
    <FormWindow
      title={site ? `Change ${site.name}` : 'Add a program'}
      action={site ? 'Save' : 'Add program'}
      pending={create.isPending || change.isPending}
      error={error}
      fields={['name', 'host', 'address', 'port']}
      close={close}
      send={send}
    >
      <Field
        ref={focus}
        label="Name"
        name="name"
        required
        maxLength={200}
        placeholder="Home Assistant"
        defaultValue={site?.name}
        error={error}
      />
      {!site && (
        <Field
          {...typing}
          label="Domain"
          name="host"
          required
          placeholder="home.example.com"
          hint="Its DNS record must lead to this server."
        />
      )}
      <div className="grid gap-4 md:grid-cols-[7rem_1fr_7rem]">
        <Select label="Speaks" name="scheme" defaultValue={site?.scheme ?? 'http'}>
          <option value="http">HTTP</option>
          <option value="https">HTTPS</option>
        </Select>
        <Field
          {...typing}
          label="IP address"
          name="address"
          required
          placeholder="192.168.1.20"
          defaultValue={site?.address}
        />
        <Field
          label="Port"
          name="port"
          type="number"
          min={1}
          max={65535}
          required
          placeholder="8123"
          defaultValue={site?.port}
          error={error}
        />
      </div>
      <p className="text-muted">
        The address of another machine. This server itself, its containers and your other Podnest
        servers are not possible. With HTTPS, Podnest does not check the program’s certificate.
      </p>
      <Check
        label="Only people of the first team get in"
        hint={
          gate
            ? 'Visitors sign in to Podnest first. Apps on a phone that use this address cannot do that.'
            : 'Everyone on the internet can open the program. Make sure that it has a password of its own.'
        }
        checked={gate}
        onChange={(event) => setGate(event.target.checked)}
      />
    </FormWindow>
  )
}

function Remove({ site, close }: { site: OutsideSite; close: () => void }) {
  const refresh = useRefresh()
  const remove = api.useMutation('delete', '/outside-sites/{id}', {
    onSuccess: async (answer) => {
      offerUndo(`${site.name} was removed.`, answer)
      await refresh()
      close()
    },
  })
  return (
    <Confirm
      look="danger"
      title={`Remove ${site.name}?`}
      action="Remove program"
      pending={remove.isPending}
      error={remove.error}
      onConfirm={() => remove.mutate({ params: { path: { id: site.id } } })}
      close={close}
    >
      <p>{site.host} no longer leads to it. The program itself stays as it is.</p>
    </Confirm>
  )
}
