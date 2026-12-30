import { lazy } from 'react'

export const tab = {
  path: 'deploys',
  title: 'Deploys',
  order: 10,
  Component: lazy(() => import('./AppDeploys')),
}
