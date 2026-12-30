/**
 * The page to open after signing in, from an address such as `/sign-in?next=/projects`. Anyone can
 * make such a link, so it never leads to another site.
 */
export function nextPage(search: string): string {
  const next = new URLSearchParams(search).get('next') ?? ''
  // Browsers read `/\` like `//`, and leave out control characters.
  return /^\/(?![/\\])\P{Cc}*$/u.test(next) ? next : '/projects'
}
