import { Link, useNavigate } from '@tanstack/react-router'
import { type ReactNode, useRef, useState } from 'react'
import { useCan } from '../../api/access'
import { api, codeOf } from '../../api/client'
import { PLANNED, useFeatures } from '../../api/features'
import type { CloudChoices, Connection, NewCloudServer } from '../../api/schema'
import { Button, Empty, Field, Load, Panel, Problem, Screen } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm } from '../../ui/changes'
import { Select } from '../../ui/fields'
import { Table } from '../../ui/Table'
import { Trail } from '../../ui/Trail'
import { type Team, useConnections, useTeams } from '../connections/data'
import { groupsOf } from '../connections/form'
import { NewConnection } from '../connections/NewConnection'
import { useRefreshServers } from './data'
import { describeSize, memoryOf, newOrderKey, offersAt, priceOf } from './order'

export default function OrderServer() {
  const { planned } = useFeatures()
  if (!planned('rent_server')) return <OrderPage />
  return (
    <>
      <Trail steps={[{ to: '/servers', title: 'Servers' }]} />
      <Screen title="Order a server">
        <Empty>Ordering a server from a cloud host {PLANNED}</Empty>
      </Screen>
    </>
  )
}

function OrderPage() {
  const accounts = useConnections()
  const navigate = useNavigate()
  const can = useCan()
  const [chosen, setChosen] = useState('')
  const [adding, setAdding] = useState(false)
  const teams = useTeams().filter(({ id }) => can('connections.create', { team_id: id }))
  return (
    <>
      <Trail steps={[{ to: '/servers', title: 'Servers' }]} />
      <Screen
        title="Order a server"
        about="With your own account at a cloud host. The host charges you, not Podnest."
      >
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
                  close={() => (account ? setAdding(false) : void navigate({ to: '/servers' }))}
                  done={(id) => {
                    setChosen(id)
                    setAdding(false)
                  }}
                />
              )
            }
            if (!account) return <Empty>Your role does not allow ordering servers.</Empty>
            return (
              <Choices key={account.id} account={account}>
                <div className="min-w-0 flex-1 basis-56">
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
                </div>
                {teams.length > 0 && (
                  <Button look="plain" className="h-10" onClick={() => setAdding(true)}>
                    Add account
                  </Button>
                )}
              </Choices>
            )
          }}
        </Load>
      </Screen>
    </>
  )
}

type AccountProps = {
  account: Connection
  /** The choice of the account, which stands beside the choice of the place. */
  children: ReactNode
}

function Choices({ account, children }: AccountProps) {
  const choices = api.useQuery(
    'get',
    '/connections/{id}/servers-to-rent',
    { params: { path: { id: account.id } } },
    // Asked once for each form, so that the prices do not change under the person's eyes.
    { staleTime: Infinity, gcTime: 0, refetchOnWindowFocus: false, refetchOnReconnect: false },
  )
  if (!choices.data) {
    return (
      <>
        <div className="flex max-w-120 flex-wrap items-end gap-3">{children}</div>
        <Load query={choices}>{() => null}</Load>
      </>
    )
  }
  return (
    <Order account={account} choices={choices.data}>
      {children}
    </Order>
  )
}

function Order({ account, choices, children }: AccountProps & { choices: CloudChoices }) {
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
    return (
      <>
        <div className="flex max-w-120 flex-wrap items-end gap-3">{children}</div>
        <Empty>This cloud host has nothing to order right now.</Empty>
      </>
    )
  }
  return (
    <form
      className="grid items-start gap-6 lg:grid-cols-[minmax(0,1fr)_22rem]"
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
      <div className="flex min-w-0 flex-col gap-4">
        <div className="flex flex-wrap items-end gap-3">
          {children}
          <div className="min-w-0 flex-1 basis-56">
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
          </div>
        </div>
        {/* A click anywhere on a row chooses it, because its label covers the row. */}
        <div className="[&_tbody_tr]:relative [&_tr:has(:checked)]:bg-selected">
          <Table
            label="Sizes"
            rows={offers}
            id={({ size }) => size.id}
            empty="Nothing can be ordered here."
            columns={[
              {
                title: 'Size',
                cell: ({ size }) => (
                  <label className="flex cursor-pointer items-center gap-3 after:absolute after:inset-0">
                    <input
                      type="radio"
                      name="size"
                      required
                      value={size.id}
                      checked={size.id === sizeId}
                      onChange={() => setSizeId(size.id)}
                      className="relative z-10 size-4 accent-button"
                    />
                    <span>
                      {size.name}
                      {size.arm && <span className="font-normal text-muted"> ARM</span>}
                      <span className="block text-[13px] font-normal text-muted md:hidden">
                        {describeSize(size)}
                      </span>
                    </span>
                  </label>
                ),
              },
              { title: 'CPUs', right: true, wideOnly: true, cell: ({ size }) => size.cpus },
              {
                title: 'Memory',
                right: true,
                wideOnly: true,
                cell: ({ size }) => memoryOf(size),
              },
              {
                title: 'Disk',
                right: true,
                wideOnly: true,
                cell: ({ size }) => `${size.disk_gb} GB`,
              },
              {
                title: 'Price a month',
                right: true,
                cell: ({ price }) => price ?? <span className="text-muted">Not known</span>,
              },
            ]}
          />
        </div>
      </div>
      <section
        aria-label="Your order"
        className="flex flex-col gap-5 rounded-lg border border-line bg-raised p-5 shadow-card lg:sticky lg:top-20"
      >
        <div>
          <h2 className="text-lg font-semibold">{offer ? offer.size.name : 'Your order'}</h2>
          <p className="text-muted">
            {offer ? describeSize(offer.size) : 'Choose a size from the list.'}
          </p>
        </div>
        <Field label="Name" name="name" required error={error} />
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
        <div className="flex flex-col gap-4 border-t border-line pt-4">
          <p className="flex items-baseline justify-between gap-4">
            <span className="text-muted">Price</span>
            <span className="text-right font-semibold">{offer ? priceOf(offer.price) : '–'}</span>
          </p>
          <Button type="submit" disabled={!offer || plan.isPending || buy.isPending}>
            Continue
          </Button>
          <p className="text-[13px] text-muted">Nothing is ordered yet. You confirm it next.</p>
        </div>
      </section>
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
    <Section title="Your account" about="First, connect your account at a cloud host.">
      <Load query={providers}>
        {({ items }) => (
          <Panel>
            <NewConnection
              groups={groupsOf(items).filter(({ kind }) => kind === 'cloud')}
              {...props}
            />
          </Panel>
        )}
      </Load>
    </Section>
  )
}
