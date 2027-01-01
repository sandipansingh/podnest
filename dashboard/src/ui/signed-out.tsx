import { useQueryClient } from '@tanstack/react-query'
import { ExternalLink } from 'lucide-react'
import { useEffect, useEffectEvent, useRef, useState } from 'react'
import { api } from '../api/client'
import { Button, buttonLook } from '.'
import { useTyped } from './typed'
import { Window } from './Window'

/** What was refused because nobody is signed in any more. */
type What = 'read' | 'save'
type Told = (what: What | undefined) => boolean

/** The window on the page, if there is one. It says whether it takes care of it. */
let told: Told = () => false

/**
 * Tells that the server refused something, as nobody is signed in any more. True if the page stays
 * as it is, so that nothing typed is lost.
 */
export const wasSignedOut = (what: What) => told(what)
export const isSignedIn = () => void told(undefined)

/** Reaches the other tabs of this browser, never the own one. */
const others = new BroadcastChannel('podnest-sign-out')
/** Somebody left on purpose. Then nothing of them may stay in another tab, also nothing typed. */
export const leaveOtherTabs = () => others.postMessage(undefined)
const leave = () => window.location.replace('/')

/** A password stands in no page for the next one at this computer. Who types it can do so again. */
function emptyPasswords() {
  const write = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
  for (const field of document.querySelectorAll('input[type=password]')) {
    // As if a person did it, so that React notices.
    write?.call(field, '')
    field.dispatchEvent(new Event('input', { bubbles: true }))
  }
}

/**
 * Put it once on the pages of who is signed in. After the sign-in ended, it keeps what was typed
 * there: people sign in again in another tab, and save then.
 */
export function SignedOut() {
  const typed = useTyped(useRef(document.documentElement))
  // `closed` once a person has read it. Until they are signed in, only a new save opens it again.
  const [state, setState] = useState<'open' | 'closed'>()
  const hear = useEffectEvent<Told>((what) => {
    if (what === undefined) {
      setState(undefined)
      return true
    }
    if (what === 'save') setState('open')
    // Nothing would be lost, so the sign-in page can open.
    else if (state !== 'open' && !typed()) return false
    else setState((now) => now ?? 'open')
    return true
  })
  useEffect(() => {
    told = (what) => hear(what)
    others.addEventListener('message', leave)
    return () => {
      told = () => false
      others.removeEventListener('message', leave)
    }
  }, [])
  useEffect(() => {
    if (state === 'open') emptyPasswords()
  }, [state])
  // Somebody else signed in, in another tab. They must neither see nor save what the first typed.
  const id = api.useQuery('get', '/me').data?.id
  const first = useRef(id)
  useEffect(() => {
    first.current ??= id
    if (id !== first.current) leave()
  }, [id])
  const queries = useQueryClient()
  useEffect(() => {
    if (!state) return undefined
    // Back from signing in, which can also be in another window beside this one.
    const look = () => void queries.refetchQueries({ queryKey: ['get', '/me'] })
    window.addEventListener('focus', look)
    return () => window.removeEventListener('focus', look)
  }, [state, queries])
  if (state !== 'open') return null
  const close = () => setState('closed')
  return (
    <Window title="You were signed out" close={close}>
      <p className="text-muted">
        What you typed is still here, except for passwords. Sign in again in a new tab, come back to
        this one, and save.
      </p>
      <div className="flex flex-wrap justify-end gap-2">
        <Button look="plain" onClick={close}>
          Close
        </Button>
        <a href="/sign-in" target="_blank" rel="noreferrer" className={buttonLook('main')}>
          <ExternalLink size={16} />
          Sign in
        </a>
      </div>
    </Window>
  )
}
