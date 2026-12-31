import type { RouteComponent } from '@tanstack/react-router'
import type { LucideIcon } from 'lucide-react'

export type Page = {
  /** Such as `/projects/$projectId`. Read the ID with `useParams({ strict: false })`. */
  path: string
  Component: RouteComponent
}

/**
 * One part of the dashboard. Each folder here exports one as `area` from its `index.tsx`, and is
 * found by itself. Load the screens with `lazy()`, so that a page only loads its own code.
 */
export type Area = Page & {
  title: string
  /** Where the link to it stands. */
  nav: 'main' | 'settings' | 'none'
  /** Stands before its link. Every area with a link needs one. */
  icon?: LucideIcon
  /** The heading above its link in the settings menu. Areas with the same one stand together. */
  group?: string
  /** The place among the links. Lower ones come first. */
  order?: number
  /** Screens below `path`. */
  pages?: Page[]
  /** For people who are not signed in. Shown without the navigation. */
  signedOut?: boolean
}

const found = import.meta.glob<Area>('./*/index.tsx', { eager: true, import: 'area' })

export const areas = Object.values(found).toSorted(
  (a, b) => (a.order ?? 100) - (b.order ?? 100) || a.title.localeCompare(b.title),
)

export const pages: Page[] = areas.flatMap((area) => [area, ...(area.pages ?? [])])
