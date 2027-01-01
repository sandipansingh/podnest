import { useState } from 'react'
import { allows } from '../../api/access'
import { api } from '../../api/client'
import type { DomainRegistration, RegistrationTeam } from '../../api/schema'
import { Button, Load, Screen } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm, offerUndo } from '../../ui/changes'
import { useNow } from '../../ui/now'
import { Status } from '../../ui/Status'
import { type Column, List, Row, Table } from '../../ui/Table'
import { useRefresh } from '../projects/data'
import { Named } from '../teams/parts'
import { stateOf } from './words'

/** When the domains of a team must be renewed, wherever they were bought. */
export default function DomainEnds() {
  const roles = api.useQuery('get', '/me').data?.teams ?? []
  const found = api.useQuery('get', '/domain-registrations', {}, { refetchInterval: 60_000 })
  const now = useNow()
  const [open, setOpen] = useState<RegistrationTeam>()
  return (
    <Screen
      title="Domain registrations"
      about="When each of your domains must be renewed where you bought it. Podnest warns you 30 days and 7 days before."
    >
      <Load query={found}>
        {({ teams, domains }) => {
          const names = new Map(teams.map(({ id, name }) => [id, name]))
          return (
            <>
              <Section
                title="Warnings"
                about="Once it is on, the names of the team's domains go to their public registries. Nothing else leaves the server."
              >
                <List label="Warnings">
                  {teams.map((team) => (
                    <Row
                      key={team.id}
                      title={
                        <span className="flex flex-wrap items-center gap-3">
                          {team.name}
                          <Status look={team.on ? 'live' : 'asleep'}>
                            {team.on ? 'On' : 'Off'}
                          </Status>
                        </span>
                      }
                      about={
                        team.on
                          ? 'Messages go to the places that get news about domains.'
                          : 'Nobody is warned, and no registry is asked.'
                      }
                    >
                      {allows(roles, 'domains.update', { team_id: team.id }) && (
                        <Button
                          look={team.on ? 'warn-soft' : 'go-soft'}
                          aria-label={`Switch the warnings of ${team.name} ${team.on ? 'off' : 'on'}`}
                          onClick={() => setOpen(team)}
                        >
                          {team.on ? 'Switch off' : 'Switch on'}
                        </Button>
                      )}
                    </Row>
                  ))}
                </List>
              </Section>
              {teams.some(({ on }) => on) && (
                <Section title="Domains">
                  <Table
                    label="Domains"
                    rows={domains}
                    id={({ team_id, name }) => `${team_id} ${name}`}
                    columns={columns(now, names)}
                    empty="No app has a domain of its own yet."
                  />
                </Section>
              )}
            </>
          )
        }}
      </Load>
      {open && <Switch team={open} close={() => setOpen(undefined)} />}
    </Screen>
  )
}

const columns = (now: number, teams: Map<string, string>): Column<DomainRegistration>[] => [
  {
    title: 'Domain',
    cell: ({ name, hosts }) => {
      const others = hosts.filter((host) => host !== name)
      return (
        <Named
          about={others.length > 0 && <span className="wrap-anywhere">{others.join(', ')}</span>}
        >
          <span className="wrap-anywhere">{name}</span>
        </Named>
      )
    },
  },
  ...(teams.size > 1
    ? [
        {
          title: 'Team',
          wideOnly: true,
          cell: ({ team_id }: DomainRegistration) => (
            <span className="text-muted">{teams.get(team_id)}</span>
          ),
        },
      ]
    : []),
  {
    title: 'Registration',
    cell: (one) => {
      const { look, word, why } = stateOf(one, now)
      return (
        <>
          <Status look={look} still>
            {word}
          </Status>
          {why && <span className="mt-1 block text-muted">{why}</span>}
        </>
      )
    },
  },
  {
    title: 'Ends on',
    wideOnly: true,
    right: true,
    cell: ({ ends_at }) => (
      <span className="text-muted">
        {ends_at == null
          ? '–'
          : new Date(ends_at).toLocaleDateString('en', { dateStyle: 'medium' })}
      </span>
    ),
  },
]

function Switch({ team, close }: { team: RegistrationTeam; close: () => void }) {
  const refresh = useRefresh()
  const on = !team.on
  const save = api.useMutation('put', '/teams/{id}/domain-registrations', {
    onSuccess: async (answer) => {
      close()
      offerUndo(
        on
          ? `${team.name} is warned before a domain ends.`
          : `${team.name} is not warned any more.`,
        answer,
      )
      await refresh()
    },
  })
  return (
    <Confirm
      title={on ? `Warn ${team.name} before a domain ends?` : `Stop warning ${team.name}?`}
      action={on ? 'Switch it on' : 'Switch it off'}
      look={on ? 'go' : 'warn'}
      pending={save.isPending}
      error={save.error}
      onConfirm={() => save.mutate({ params: { path: { id: team.id } }, body: { on } })}
      close={close}
    >
      <p>
        {on
          ? 'Podnest then asks the public registry of each ending, such as .com, when your domain ends. The registry sees the name of the domain and the address of this server.'
          : 'Nobody hears then when a domain must be renewed.'}
      </p>
    </Confirm>
  )
}
