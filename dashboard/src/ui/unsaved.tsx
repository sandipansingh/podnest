import { useQueryClient } from '@tanstack/react-query'
import { useBlocker } from '@tanstack/react-router'
import { type ReactNode, useLayoutEffect, useRef, useState } from 'react'
import { Button } from '.'
import { useTyped } from './typed'
import { KeepTyped } from './Window'

/** How long a page may take to show what was just saved. */
const SAVES_MS = 5_000
const LOOK_EVERY_MS = 50

type AskProps = {
  /** For a form that knows more than its text fields, such as its switches. */
  changed?: boolean
  /** Which way leads away from here. Without it, every other page does. */
  away?: (now: Place, next: Place) => boolean
  children: ReactNode
}

export type Place = { pathname: string; search: Record<string, unknown> }

const otherPage = (now: Place, next: Place) => now.pathname !== next.pathname

/**
 * Put it around the forms of a page or a tab. It asks before somebody leaves them with text that is
 * not saved, also with the back button or by closing the browser tab. A place that leaves by itself,
 * such as after a delete, uses `navigate({ ignoreBlocker: true })`.
 */
export function AskBeforeLeaving({ changed = false, away = otherPage, children }: AskProps) {
  const queries = useQueryClient()
  const place = useRef<HTMLDivElement>(null)
  const typed = useTyped(place)
  // The question can wait for a save, so it must see what is true by then.
  const now = useRef(changed)
  useLayoutEffect(() => {
    now.current = changed
  }, [changed])
  const unsaved = () => typed() || now.current
  const question = useBlocker({
    shouldBlockFn: async ({ current, next }) => {
      // Without a session nothing can be saved any more.
      if (!away(current, next) || next.pathname === '/sign-in') return false
      // Somebody who saves and leaves at once has nothing to lose, unless it fails.
      const from = Date.now()
      while (unsaved() && queries.isMutating() > 0 && Date.now() - from < SAVES_MS) {
        await new Promise((done) => setTimeout(done, LOOK_EVERY_MS))
      }
      return unsaved()
    },
    enableBeforeUnload: unsaved,
    withResolver: true,
  })
  return (
    <div ref={place} className="contents">
      {children}
      {question.status === 'blocked' && (
        <KeepTyped leaves keep={question.reset} close={question.proceed} />
      )}
    </div>
  )
}

type FreshProps<T> = {
  /** What the form shows and changes, as the server has it now. */
  now: T
  /** The saved values of `now` as a text. Other ones start the form again. */
  saved: string
  /** It has something that is not saved. */
  changed: boolean
  /** Sets `changed` back, because somebody wants the new values. */
  drop: () => void
  /** Draws the form for these values, which can be older than `now`. */
  children: (shown: T) => ReactNode
}

/**
 * A form that starts again when its values change on the server, for example after an undo. While it
 * has something that is not saved, it stays and says so instead. It goes on with the values it
 * started with, so that saving sends only what was changed in it.
 */
export function FreshForm<T>({ now, saved, changed, drop, children }: FreshProps<T>) {
  const [start, setStart] = useState({ now, saved })
  const old = start.saved !== saved
  if (old && !changed) setStart({ now, saved })
  return (
    <>
      {old && (
        <output className="flex flex-wrap items-center justify-between gap-3 rounded-md border border-building/30 bg-building-bg px-4 py-3">
          <span className="min-w-48 flex-1">
            These settings were changed somewhere else. What you typed is still here.
          </span>
          <Button look="plain" onClick={drop}>
            Load the new ones
          </Button>
        </output>
      )}
      <FormOf key={start.saved} shown={old ? start.now : now} draw={children} />
    </>
  )
}

const FormOf = <T,>({ shown, draw }: { shown: T; draw: (shown: T) => ReactNode }) => draw(shown)
