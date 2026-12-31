import { Link } from '@tanstack/react-router'
import { type ComponentType, lazy } from 'react'
import type { Project, Service } from '../../api/schema'

/** One tab on the page of an app or a project. It draws no `Screen`, the page around it does. */
export type Tab<Props> = {
  /** The end of the address, such as `logs`. */
  path: string
  title: string
  /** Lower ones come first. */
  order: number
  Component: ComponentType<Props>
}

export type AppTab = Tab<{ app: Service; project: Project }>
export type ProjectTab = Tab<{ project: Project }>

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

export function TabLinks({ base, first, tabs }: TabLinksProps) {
  const link = (to: string, title: string) => (
    <Link
      key={to}
      to={to}
      activeOptions={{ exact: true, includeSearch: false }}
      className="rounded-sm px-3 py-1.5 text-muted hover:text-text"
      activeProps={{ className: 'bg-selected text-text' }}
    >
      {title}
    </Link>
  )
  return (
    <nav aria-label="Parts" className="flex flex-wrap gap-1">
      {link(base, first)}
      {tabs.map((tab) => link(`${base}/${tab.path}`, tab.title))}
    </nav>
  )
}

/** The way back up, above the title. */
export function Trail({ steps }: { steps: { to: string; title: string }[] }) {
  return (
    <nav aria-label="Breadcrumb" className="mb-2">
      <ol className="flex flex-wrap gap-2 text-muted">
        {steps.map((step) => (
          <li key={step.to} className="flex min-w-0 gap-2">
            <Link to={step.to} className="truncate hover:text-text">
              {step.title}
            </Link>
            <span aria-hidden="true">/</span>
          </li>
        ))}
      </ol>
    </nav>
  )
}
