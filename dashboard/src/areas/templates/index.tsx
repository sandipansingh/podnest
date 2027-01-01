import { LayoutGrid } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

const Installed = lazy(() => import('./Installed'))

export const area: Area = {
  path: '/templates',
  title: 'One-click services',
  nav: 'main',
  icon: LayoutGrid,
  order: 2,
  Component: lazy(() => import('./Templates')),
  pages: [
    { path: '/templates/own/new', Component: lazy(() => import('./NewOwn')) },
    { path: '/templates/own/$templateId', Component: lazy(() => import('./EditOwn')) },
    { path: '/templates/$slug', Component: lazy(() => import('./OneTemplate')) },
    { path: '/templates/installed/$serviceId', Component: Installed },
    { path: '/templates/installed/$serviceId/$tab', Component: Installed },
  ],
}
