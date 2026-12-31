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

/** Vite says when a file did not come. This does not depend on the words of each browser. */
export function watchLostFiles() {
  window.addEventListener('vite:preloadError', ({ payload }) => {
    lost.add(payload)
    if (loading || !mayLoadAgain(window.sessionStorage, navigator.onLine)) return
    loading = true
    window.location.reload()
  })
}
