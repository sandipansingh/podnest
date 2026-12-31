import { nextPage } from '../sign-in/next'

const KEY = 'connect.back'

/** Remembers in this tab where to go on after GitHub, which does not pass such things along. */
export const rememberBack = (page: string) => sessionStorage.setItem(KEY, page)

/** The page to go on with, with the new connection. Never one of another site. */
export function backPage(connection?: string): string {
  const saved = new URLSearchParams({ next: sessionStorage.getItem(KEY) ?? '' })
  const page = new URL(nextPage(`?${saved}`), window.location.origin)
  if (connection) page.searchParams.set('connection', connection)
  return page.pathname + page.search
}
