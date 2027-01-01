import { Globe, HardDrive, KeyRound, RefreshCw, SlidersHorizontal } from 'lucide-react'
import type { ReactNode } from 'react'
import { codeOf } from '../../api/client'
import { Empty, Screen } from '../../ui'
import { Tabs } from '../../ui/Tabs'

const tabs = [
  { to: '/settings', title: 'General', icon: SlidersHorizontal },
  { to: '/settings/domains', title: 'Domains', icon: Globe },
  { to: '/settings/sign-in', title: 'Sign-in', icon: KeyRound },
  { to: '/settings/disk', title: 'Disk', icon: HardDrive },
  { to: '/settings/updates', title: 'Updates', icon: RefreshCw },
]

type PageProps = { actions?: ReactNode; children: ReactNode }

/** The frame of the pages for the whole install. */
export function Page(props: PageProps) {
  return (
    <Screen
      title="Settings"
      about="For this whole Podnest, and all of its teams."
      actions={props.actions}
    >
      <Tabs label="Parts of the settings" tabs={tabs} />
      {props.children}
    </Screen>
  )
}

export const isForbidden = (error: unknown) => codeOf(error) === 'forbidden'

export const OnlyFirstTeam = () => (
  <Empty>
    These settings are for the whole install. Only people in its first team can see them.
  </Empty>
)
