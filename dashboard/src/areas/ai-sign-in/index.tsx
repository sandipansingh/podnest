import { lazy } from 'react'
import type { Area } from '..'

/** An AI app that runs elsewhere, such as ChatGPT, sends people here to let it in. */
export const area: Area = {
  path: '/connect-ai',
  title: 'Connect an AI app',
  nav: 'none',
  Component: lazy(() => import('./ConnectAi')),
}
