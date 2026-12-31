import { Link, useNavigate } from '@tanstack/react-router'
import { useRef, useState } from 'react'
import { useCan } from '../../api/access'
import { api, codeOf } from '../../api/client'
import type { CloudChoices, Connection, NewCloudServer } from '../../api/schema'
import { Button, Empty, Field, Load, Problem, Screen } from '../../ui'
import { Confirm } from '../../ui/changes'
import { Check, Select } from '../../ui/fields'
import { type Team, useConnections, useTeams } from '../connections/data'
import { groupsOf } from '../connections/form'
import { NewConnection } from '../connections/NewConnection'
import { Trail } from '../projects/tabs'
import { useRefreshServers } from './data'
import { describeSize, newOrderKey, offersAt, priceOf } from './order'

export default function OrderServer() {
  const accounts = useConnections()
  const navigate = useNavigate()
  const can = useCan()
  const [chosen, setChosen] = useState('')
  const [adding, setAdding] = useState(false)
  const teams = useTeams().filter(({ id }) => can('connections.create', { team_id: id }))
  return (
    <div>
      <Trail
        steps={[
          { to: '/servers', title: 'Servers' },
          { to: '/servers/new', title: 'Add server' },
        ]}
      />
      <Screen title="Order a server">
        <p className="max-w-prose text-muted">
          Podnest orders it with your own account at a cloud host. The host charges you, not
          Podnest.
        </p>
        <Load query={accounts}>
          {(all) => {
            const usable = all.filter(
              (one) => one.kind === 'cloud' && can('servers.create', { team_id: one.team_id }),
            )
            const account = usable.find(({ id }) => id === chosen) ?? usable[0]
            if (adding || (!account && teams.length > 0)) {
              return (
                <NewAccount
                  teams={teams}
                  close={() => (account ? setAdding(false) : void navigate({ to: '/servers/new' }))}
                  done={(id) => {
                    setChosen(id)
                    setAdding(false)
                  }}
                />
              )
            }
            if (!account) return <Empty>Your role does not allow ordering servers.</Empty>
            return (
              <>
                <div className="flex max-w-lg flex-wrap items-end gap-3">
                  <Select
                    label="Account"
                    value={account.id}
                    onChange={(event) => setChosen(event.target.value)}
                  >
                    {usable.map(({ id, name }) => (
                      <option key={id} value={id}>
                        {name}
                      </option>
                    ))}
                  </Select>
                  {teams.length > 0 && (
                    <Button look="plain" onClick={() => setAdding(true)}>
                      Add account
                    </Button>
                  )}
                </div>
                <Choices key={account.id} account={account} />
              </>
            )
          }}
        </Load>
      </Screen>
    </div>
  )
}

function Choices({ account }: { account: Connection }) {
  const choices = api.useQuery(
    'get',
    '/connections/{id}/servers-to-rent',
    { params: { path: { id: account.id } } },
    // Asked once for each form, so that the prices do not change under the person's eyes.
    { staleTime: Infinity, gcTime: 0, refetchOnWindowFocus: false, refetchOnReconnect: false },
  )
  return <Load query={choices}>{(data) => <Order account={account} choices={data} />}</Load>
}

function Order({ account, choices }: { account: Connection; choices: CloudChoices }) {
  const navigate = useNavigate()
  const refresh = useRefreshServers()
  // The same for every try from this form, so that one order never buys two servers.
  const [order_key] = useState(newOrderKey)
  const [location, setLocation] = useState(choices.locations[0]?.id ?? '')
  const [sizeId, setSizeId] = useState('')
  const [question, setQuestion] = useState<{ order: NewCloudServer; warnings: string[] }>()

  const offers = offersAt(choices, location)
  const offer = offers.find(({ size }) => size.id === sizeId)
  // A double click comes before the button is disabled.
  const sending = useRef(false)
  const plan = api.useMutation('post', '/servers/create-in-cloud', {
    onSuccess: (answer, { body }) => {
      if ('change' in answer) setQuestion({ order: body, warnings: answer.change.warnings })
    },
  })
  const buy = api.useMutation('post', '/servers/create-in-cloud', {
    onSuccess: async (answer) => {
      void refresh()
      if ('id' in answer) await navigate({ to: `/servers/${answer.id}` })
    },
    onError: () => {
      setQuestion(undefined)
      void refresh()
    },
    onSettled: () => {
      sending.current = false
    },
  })
  const error = buy.error ?? plan.error
  const unsure = ['unreachable', 'conflict'].includes(codeOf(buy.error) ?? '')

  if (choices.locations.length === 0 || choices.images.length === 0) {
    return <Empty>This cloud host has nothing to order right now.</Empty>
  }
  return (
    <form
      className="flex max-w-lg flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        if (!offer) return
        const form = new FormData(event.currentTarget)
        buy.reset()
        plan.mutate({
          params: { query: { plan: true } },
          body: {
            team_id: form.get('for') === 'every' ? null : account.team_id,
            name: String(form.get('name')),
            connection_id: account.id,
            location,
            size: offer.size.id,
            image: String(form.get('image')),
            monthly_price: offer.price,
            order_key,
          },
        })
      }}
    >
      <Field label="Name" name="name" required error={error} />
      <Select
        label="Place"
        name="location"
        value={location}
        error={error}
        onChange={(event) => setLocation(event.target.value)}
      >
        {choices.locations.map(({ id, name }) => (
          <option key={id} value={id}>
            {name}
          </option>
        ))}
      </Select>
      <fieldset className="flex flex-col gap-2">
        <legend className="mb-1">Size</legend>
        {offers.length === 0 && <p className="text-muted">Nothing can be ordered here.</p>}
        {offers.map(({ size, price }) => (
          <Check
            key={size.id}
            type="radio"
            name="size"
            required
            label={`${size.name}: ${priceOf(price)}`}
            hint={describeSize(size)}
            checked={size.id === sizeId}
            onChange={() => setSizeId(size.id)}
          />
        ))}
      </fieldset>
      <Select label="System" name="image" error={error}>
        {choices.images.map(({ id, name }) => (
          <option key={id} value={id}>
            {name}
          </option>
        ))}
      </Select>
      <Select
        label="Who can use it"
        name="for"
        hint="Only an owner of the first team can add a server for every team."
      >
        <option value="team">The team of this account</option>
        <option value="every">Every team</option>
      </Select>
      <Problem error={error} fields={['name', 'location', 'image']} />
      {unsure && (
        <p>
          The order may have arrived.{' '}
          <Link to="/servers" className="underline">
            Look in the list of servers
          </Link>{' '}
          before you order again. Trying again on this page never buys a second server.
        </p>
      )}
      <Button type="submit" disabled={plan.isPending || buy.isPending} className="self-start">
        Continue
      </Button>
      {question && (
        <Confirm
          title={`Order the server ${question.order.name}?`}
          action="Order and pay"
          pending={buy.isPending}
          onConfirm={() => {
            if (sending.current) return
            sending.current = true
            buy.mutate({ body: question.order })
          }}
          close={() => {
            // An order on its way cannot be called back.
            if (!buy.isPending) setQuestion(undefined)
          }}
        >
          <p className="font-medium">{priceOf(question.order.monthly_price)}</p>
          {question.warnings.map((warning) => (
            <p key={warning}>{warning}</p>
          ))}
          <p>You cannot undo this.</p>
        </Confirm>
      )}
    </form>
  )
}

type NewAccountProps = { teams: Team[]; close: () => void; done: (id: string) => void }

function NewAccount(props: NewAccountProps) {
  const providers = api.useQuery('get', '/providers')
  return (
    <>
      <p className="max-w-prose">First, connect your account at a cloud host.</p>
      <Load query={providers}>
        {({ items }) => (
          <NewConnection
            groups={groupsOf(items).filter(({ kind }) => kind === 'cloud')}
            {...props}
          />
        )}
      </Load>
    </>
  )
}
