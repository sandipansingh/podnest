/**
 * The page to open after signing in, from an address such as `/sign-in?next=/projects`. Anyone can
 * make such a link, so it never leads to another site.
 */
export function nextPage(search: string): string {
  const next = new URLSearchParams(search).get('next') ?? ''
  // Browsers read `/\` like `//`, and leave out control characters.
  return /^\/(?![/\\])\P{Cc}*$/u.test(next) ? next : '/projects'
}

const KEPT = 'podnest:next'
const LASTS_MS = 15 * 60 * 1000

/** Keeps the page to open, because the login page of a company always comes back to `/`. */
export function keepNext(search: string, now = Date.now()) {
  sessionStorage.setItem(KEPT, `${now} ${search}`)
}

/** The page that was kept, once. */
export function takeNext(now = Date.now()): string {
  const [at, search] = (sessionStorage.getItem(KEPT) ?? '').split(/ (.*)/s)
  sessionStorage.removeItem(KEPT)
  return nextPage(now - Number(at) < LASTS_MS ? (search ?? '') : '')
}
