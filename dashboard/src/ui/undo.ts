import { useSyncExternalStore } from 'react'

export type Undoable = { text: string; eventId: string }

// Outside of React, so that the offer stays when the page changes.
let offered: Undoable | undefined
const listeners = new Set<() => void>()

function set(next: Undoable | undefined) {
  offered = next
  for (const tell of listeners) tell()
}

/** Offers to take a change back. `answer` is what the API gave for it. */
export function offerUndo(text: string, answer: unknown) {
  const { audit_event_id: eventId } = (answer ?? {}) as { audit_event_id?: unknown }
  if (typeof eventId === 'string') set({ text, eventId })
}

export const currentUndo = () => offered

export const closeUndo = () => set(undefined)

export const useUndo = () =>
  useSyncExternalStore((listener) => {
    listeners.add(listener)
    return () => listeners.delete(listener)
  }, currentUndo)
