import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/setup',
  title: 'Set up Podnest',
  nav: 'none',
  signedOut: true,
  Component: lazy(() => import('./Setup')),
}
