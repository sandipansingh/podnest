import type { ReactNode } from 'react'
import { api } from '../../api/client'
import { Empty, Load, Screen } from '../../ui'
import { Section } from '../../ui/Card'
import { Tabs } from '../../ui/Tabs'
import { Steps } from '../../ui/Window'
import { useTeamsForNew } from '../projects/data'
import { Trail } from '../projects/tabs'

export type Teams = ReturnType<typeof useTeamsForNew>

/** The page around every import: where it comes from as tabs, and who may do it. */
export function Frame(props: {
  from: 'coolify' | 'dokploy' | 'podnest'
  children: (teams: Teams) => ReactNode
}) {
  const me = api.useQuery('get', '/me')
  const teams = useTeamsForNew()
  return (
    <>
      <Trail steps={[{ to: '/projects', title: 'Projects' }]} />
      <Screen
        title="Import"
        about="You first see what comes over. Nothing changes on the old side, and nothing is deployed."
      >
        <Tabs
          label="Where from"
          tabs={[
            { to: '/import', title: 'Coolify', active: props.from === 'coolify' },
            {
              to: '/import',
              search: { from: 'dokploy' },
              title: 'Dokploy',
              active: props.from === 'dokploy',
            },
            { to: '/import/podnest', title: 'Podnest' },
          ]}
        />
        <Load query={me}>
          {() =>
            teams.length === 0 ? (
              <Empty>You may not create projects, so you cannot import any.</Empty>
            ) : (
              props.children(teams)
            )
          }
        </Load>
      </Screen>
    </>
  )
}

/** The form on the left, and beside it what to do on the old side. */
export function Beside(props: {
  steps: { title: string; about: ReactNode }[]
  children: ReactNode
}) {
  return (
    <div className="grid items-start gap-6 lg:grid-cols-[minmax(0,30rem)_minmax(0,1fr)]">
      <div className="rounded-lg border border-line bg-panel p-5 shadow-card">{props.children}</div>
      <div className="rounded-lg border border-line bg-panel p-5">
        <Section title="How it works">
          <Steps
            steps={props.steps.map(({ title, about }) => ({
              title,
              children: <p className="text-muted">{about}</p>,
            }))}
          />
        </Section>
      </div>
    </div>
  )
}

/** The same two last steps for every platform. */
export const LAST_STEPS = [
  {
    title: 'Look at what comes over',
    about: 'Podnest lists each app, database and env var, and what you have to do by hand.',
  },
  {
    title: 'Import, then deploy',
    about: 'Apps are created but do not run yet. Check each one and deploy it from its own page.',
  },
]
