import { Rocket } from 'lucide-react'
import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/deploys',
  title: 'Deploys',
  nav: 'main',
  needs: { right: 'deploys.read', in: 'project' },
  icon: Rocket,
  order: 2,
  Component: lazy(() => import('./Deploys')),
  pages: [{ path: '/deploys/$deployId', Component: lazy(() => import('./OneDeploy')) }],
}
