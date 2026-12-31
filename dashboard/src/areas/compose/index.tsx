import { Navigate } from '@tanstack/react-router'
import { lazy } from 'react'
import type { Area } from '..'

const ComposePage = lazy(() => import('./ComposePage'))

export const area: Area = {
  path: '/compose',
  title: 'Docker Compose',
  nav: 'none',
  // They are in the list of their project.
  Component: () => <Navigate to="/projects" replace />,
  pages: [
    { path: '/compose/new/$projectId', Component: lazy(() => import('./NewCompose')) },
    { path: '/compose/$serviceId', Component: ComposePage },
    { path: '/compose/$serviceId/$tab', Component: ComposePage },
  ],
}
