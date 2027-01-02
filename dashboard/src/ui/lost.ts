/*
 * A page only loads its own files, so one of them can get lost on a bad connection. The browser and
 * `lazy()` both remember that it failed, so only loading the whole page again helps.
 */

const KEPT = 'podnest:loaded-again'
const PAUSE_MS = 10 * 60 * 1000

/** Whether the page may load again by itself: once, so that it never goes round in a loop. */
export function mayLoadAgain(
  kept: Pick<Storage, 'getItem' | 'setItem'>,
  online: boolean,
  now = Date.now(),
): boolean {
  if (!online) return false
  try {
    const last = kept.getItem(KEPT)
    if (last !== null && now - Number(last) < PAUSE_MS) return false
    kept.setItem(KEPT, String(now))
    // Some browsers keep nothing and do not say so.
    return kept.getItem(KEPT) === String(now)
  } catch {
    return false
  }
}

const lost = new WeakSet<object>()
let loading = false

/** What happened to a page that failed. */
export function reasonOf(error: unknown): 'loads again' | 'lost file' | 'broken' {
  if (loading) return 'loads again'
  return typeof error === 'object' && error !== null && lost.has(error) ? 'lost file' : 'broken'
}

/** The page must not wait for ever for a server that says nothing. */
const LONGEST_MS = 5_000

/**
 * Loads the page again. Safari keeps the answer "502" for a file, as it comes while Podnest starts
 * again, and then does not even ask for the file when the page loads the next time. So the files are
 * asked for once more first, past everything that was kept.
 */
export async function loadAgain() {
  const files = document.querySelectorAll<HTMLLinkElement>('link[rel="modulepreload"]')
  const signal = AbortSignal.timeout(LONGEST_MS)
  await Promise.allSettled([...files].map(({ href }) => fetch(href, { cache: 'reload', signal })))
  window.location.reload()
}

/** Vite says when a file did not come. This does not depend on the words of each browser. */
export function watchLostFiles() {
  window.addEventListener('vite:preloadError', ({ payload }) => {
    lost.add(payload)
    if (loading || !mayLoadAgain(window.sessionStorage, navigator.onLine)) return
    loading = true
    void loadAgain()
  })
}
