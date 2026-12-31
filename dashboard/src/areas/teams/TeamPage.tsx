import { useParams } from '@tanstack/react-router'
import { type ComponentType, lazy } from 'react'
import { api } from '../../api/client'
import type { Team } from '../../api/schema'
import { Load, Problem, Screen } from '../../ui'
import { TabLinks, Trail } from '../projects/tabs'
import Members from './Members'
import { Logo } from './Teams'

type TeamTab = { path: string; title: string; Component: ComponentType<{ team: Team }> }

const tabs: TeamTab[] = [
  { path: 'roles', title: 'Roles', Component: lazy(() => import('./Roles')) },
  { path: 'limits', title: 'Limits', Component: lazy(() => import('./Limits')) },
  {
    path: 'company-login',
    title: 'Company login',
    Component: lazy(() => import('./CompanyLogin')),
  },
  { path: 'settings', title: 'Settings', Component: lazy(() => import('./Settings')) },
]

export default function TeamPage() {
  const { teamId = '', tab } = useParams({ strict: false }) as { teamId?: string; tab?: string }
  const team = api.useQuery('get', '/teams/{id}', { params: { path: { id: teamId } } })
  const Tab = tab ? tabs.find((one) => one.path === tab)?.Component : Members
  return (
    <div>
      <Trail steps={[{ to: '/teams', title: 'Teams' }]} />
      <Load query={team}>
        {(found) => (
          <Screen title={found.name} actions={<Logo team={found} />}>
            <TabLinks base={`/teams/${found.id}`} first="Members" tabs={tabs} />
            {Tab ? (
              <Tab key={found.id} team={found} />
            ) : (
              <Problem error={new Error('This page does not exist.')} />
            )}
          </Screen>
        )}
      </Load>
    </div>
  )
}
