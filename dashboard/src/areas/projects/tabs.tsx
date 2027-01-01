import { type ComponentType, lazy } from 'react'
import type { Environment, Project, Service } from '../../api/schema'
import { Tabs } from '../../ui/Tabs'

export { Trail } from '../../ui/Trail'

/** One tab on the page of an app or a project. It draws no `Screen`, the page around it does. */
export type Tab<Props> = {
  /** The end of the address, such as `logs`. */
  path: string
  title: string
  /** Lower ones come first. */
  order: number
  Component: ComponentType<Props>
}

export type AppTab = Tab<{ app: Service; project: Project }> & {
  /** Leaves it out for some apps. */
  fits?: (app: Service) => boolean
}
export type ProjectTab = Tab<{ project: Project }> & {
  /** Leaves it out for some projects, by their environments. */
  fits?: (environments: Environment[]) => boolean
}

const sorted = <T extends { order: number }>(tabs: T[]) =>
  tabs.toSorted((a, b) => a.order - b.order)

/** Areas add theirs with `export const tab: AppTab` in `src/areas/<area>/app-tab.tsx`. */
export const appTabs: AppTab[] = sorted([
  ...Object.values(import.meta.glob<AppTab>('../*/app-tab.tsx', { eager: true, import: 'tab' })),
  { path: 'env-vars', title: 'Env vars', order: 30, Component: lazy(() => import('./EnvVars')) },
  {
    path: 'settings',
    title: 'Settings',
    order: 50,
    Component: lazy(() => import('./AppSettings')),
  },
])

/** Areas add theirs with `export const tab: ProjectTab` in `src/areas/<area>/project-tab.tsx`. */
export const projectTabs: ProjectTab[] = sorted([
  ...Object.values(
    import.meta.glob<ProjectTab>('../*/project-tab.tsx', { eager: true, import: 'tab' }),
  ),
  {
    path: 'settings',
    title: 'Settings',
    order: 50,
    Component: lazy(() => import('./ProjectSettings')),
  },
])

type TabLinksProps = {
  /** The address of the first tab. */
  base: string
  first: string
  tabs: { path: string; title: string }[]
}

/** The tabs of an app, a project or a team. */
export function TabLinks({ base, first, tabs }: TabLinksProps) {
  return (
    <Tabs
      label="Parts"
      tabs={[
        { to: base, title: first },
        ...tabs.map((tab) => ({ to: `${base}/${tab.path}`, title: tab.title })),
      ]}
    />
  )
}
