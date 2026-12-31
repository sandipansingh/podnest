import {
  BellRing,
  Boxes,
  LayoutDashboard,
  type LucideIcon,
  Settings,
  ShieldCheck,
} from 'lucide-react'
import { type ComponentType, lazy } from 'react'
import type { useCan } from '../../api/access'
import type { ServerDetails } from '../../api/schema'

type Can = ReturnType<typeof useCan>

/** One tab on the page of a server. It draws no `Screen`, the page around it does. */
export type ServerTab = {
  /** The end of the address, such as `terminal`. */
  path: string
  title: string
  icon: LucideIcon
  /** Lower ones come first. The settings have 90. */
  order: number
  /** Left out for people or servers that have no use for it. */
  shown?: (can: Can, server: ServerDetails) => boolean
  Component: ComponentType<{ server: ServerDetails }>
}

/** Areas add theirs with `export const tab: ServerTab` in `src/areas/<area>/server-tab.tsx`. */
const all: ServerTab[] = [
  ...Object.values(
    import.meta.glob<ServerTab>('../*/server-tab.tsx', { eager: true, import: 'tab' }),
  ),
  {
    path: 'alerts',
    title: 'Alerts',
    icon: BellRing,
    order: 20,
    Component: lazy(() => import('./ServerAlerts')),
  },
  {
    path: 'containers',
    title: 'Containers',
    icon: Boxes,
    order: 30,
    Component: lazy(() => import('./ServerContainers')),
  },
  {
    path: 'settings',
    title: 'Settings',
    icon: Settings,
    order: 90,
    shown: (can, server) => mayChange(can, server) || mayRemove(can, server),
    Component: lazy(() => import('./ServerSettings')),
  },
]

export const serverTabs = all.toSorted((a, b) => a.order - b.order)

const placeOf = ({ team_id }: ServerDetails) => (team_id ? { team_id } : undefined)

/** People who may use a shared server, but not manage it, do not get its address. */
const isKnown = (server: ServerDetails) =>
  server.kind === 'local' || Boolean(server.host) || Boolean(server.rented)

export const mayChange = (can: Can, server: ServerDetails) =>
  isKnown(server) && can('servers.update', placeOf(server))

export const mayRemove = (can: Can, server: ServerDetails) =>
  server.kind !== 'local' && isKnown(server) && can('servers.delete', placeOf(server))

export const mayMeasure = (can: Can, server: ServerDetails) => can('usage.read', placeOf(server))

/** The links of the tabs. Server safety has a page of its own. */
export function linksOf(can: Can, server: ServerDetails) {
  const base = `/servers/${server.id}`
  const tabs = serverTabs.filter(({ shown }) => !shown || shown(can, server))
  const safety = { to: `/server-safety/${server.id}`, title: 'Safety', icon: ShieldCheck }
  return [
    { to: base, title: 'Overview', icon: LayoutDashboard },
    ...tabs
      .filter(({ order }) => order < 90)
      .map(({ path, title, icon }) => ({ to: `${base}/${path}`, title, icon })),
    ...(can('servers.protect') ? [safety] : []),
    ...tabs
      .filter(({ order }) => order >= 90)
      .map(({ path, title, icon }) => ({ to: `${base}/${path}`, title, icon })),
  ]
}
