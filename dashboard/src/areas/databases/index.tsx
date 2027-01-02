import { Database } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

const Page = lazy(() => import('./Database'))

export const area: Area = {
  path: '/databases',
  title: 'Databases',
  nav: 'main',
  needs: { right: 'databases.read', in: 'project' },
  icon: Database,
  order: 3,
  Component: lazy(() => import('./Databases')),
  pages: [
    { path: '/databases/new', Component: lazy(() => import('./NewDatabase')) },
    { path: '/databases/$serviceId', Component: Page },
    { path: '/databases/$serviceId/$tab', Component: Page },
  ],
}
