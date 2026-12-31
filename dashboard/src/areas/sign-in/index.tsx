import { lazy } from 'react'
import type { Area } from '..'

export const area: Area = {
  path: '/sign-in',
  title: 'Sign in',
  nav: 'none',
  signedOut: true,
  Component: lazy(() => import('./SignIn')),
  pages: [
    { path: '/sign-in/forgot-password', Component: lazy(() => import('./ForgotPassword')) },
    { path: '/sign-in/new-password', Component: lazy(() => import('./NewPassword')) },
  ],
}
