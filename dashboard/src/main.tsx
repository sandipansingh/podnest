import { QueryCache, QueryClient, QueryClientProvider } from '@tanstack/react-query'
import {
  createRootRoute,
  createRoute,
  createRouter,
  Link,
  Outlet,
  redirect,
  RouterProvider,
} from '@tanstack/react-router'
import { StrictMode, Suspense } from 'react'
import { createRoot } from 'react-dom/client'
import { codeOf } from './api/client'
import { areas } from './areas'
import { takeNext } from './areas/sign-in/next'
import { Screen } from './ui'
import { OwnColors } from './ui/branding'
import { AllFailed, PageFailed } from './ui/Failed'
import { Frame } from './ui/Frame'
import { watchLostFiles } from './ui/lost'
import './style.css'

watchLostFiles()

const queries = new QueryClient({
  queryCache: new QueryCache({
    onError: (error) => {
      const { pathname, href } = router.state.location
      if (codeOf(error) !== 'signed_out' || pathname === '/sign-in') return
      void router.navigate({ to: '/sign-in', search: { next: href } })
    },
  }),
  defaultOptions: {
    queries: {
      // Only a lost connection is worth trying again. Every other answer stays the same.
      retry: (count, error) => codeOf(error) === 'unreachable' && count < 2,
      staleTime: 5_000,
    },
  },
})

const root = createRootRoute({
  component: () => (
    <Suspense>
      <Outlet />
    </Suspense>
  ),
  errorComponent: AllFailed,
  notFoundComponent: () => (
    <Frame>
      <Screen title="Not found">
        <Link to="/projects" className="underline">
          Go to your projects
        </Link>
      </Screen>
    </Frame>
  ),
})

const start = createRoute({
  getParentRoute: () => root,
  path: '/',
  // The login page of a company always comes back here. The kept page may not be one of the
  // dashboard, so it is loaded in full.
  beforeLoad: () => {
    const next = takeNext()
    if (next === '/projects') throw redirect({ to: next, replace: true })
    throw redirect({ href: next, replace: true, reloadDocument: true })
  },
})

const signedIn = createRoute({
  getParentRoute: () => root,
  id: 'signed-in',
  errorComponent: AllFailed,
  component: () => (
    <Frame>
      <Suspense fallback={<p className="text-muted motion-safe:animate-late">Loading…</p>}>
        <Outlet />
      </Suspense>
    </Frame>
  ),
})

const routes = (open: boolean) =>
  areas
    .filter((area) => Boolean(area.signedOut) === open)
    .flatMap((area) => [area, ...(area.pages ?? [])])
    .map(({ path, Component }) =>
      createRoute({
        getParentRoute: () => (open ? root : signedIn),
        path,
        component: Component,
        errorComponent: open ? AllFailed : PageFailed,
      }),
    )

const router = createRouter({
  routeTree: root.addChildren([start, ...routes(true), signedIn.addChildren(routes(false))]),
})

const element = document.getElementById('root')
if (!element) throw new Error('index.html has no #root')
createRoot(element).render(
  <StrictMode>
    <QueryClientProvider client={queries}>
      <OwnColors />
      <RouterProvider router={router} />
    </QueryClientProvider>
  </StrictMode>,
)
