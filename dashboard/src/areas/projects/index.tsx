import { Boxes } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

const ProjectPage = lazy(() => import('./ProjectPage'))
const AppPage = lazy(() => import('./AppPage'))

export const area: Area = {
  path: '/projects',
  title: 'Projects',
  nav: 'main',
  icon: Boxes,
  order: 1,
  Component: lazy(() => import('./Projects')),
  pages: [
    // The projects with the window for a new one.
    { path: '/projects/new', Component: lazy(() => import('./Projects')) },
    { path: '/projects/bin', Component: lazy(() => import('./Bin')) },
    { path: '/projects/$projectId', Component: ProjectPage },
    { path: '/projects/$projectId/new-app', Component: lazy(() => import('./NewApp')) },
    { path: '/projects/$projectId/$tab', Component: ProjectPage },
    { path: '/projects/$projectId/apps/$serviceId', Component: AppPage },
    { path: '/projects/$projectId/apps/$serviceId/$tab', Component: AppPage },
  ],
}
