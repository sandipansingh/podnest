import type { UpdateStatus } from '../../api/schema'

const isGoing = (update: UpdateStatus | null | undefined) =>
  update?.state === 'waiting' || update?.state === 'running'

/** This page asked for an update. */
export type Asked = {
  /** The time of the update that was the last one then. */
  last: number
  /** The server had enough time to begin, but did not. */
  late?: boolean
}

/**
 * What to show about an update. After `asked`, the server needs a few seconds before it says
 * anything new.
 */
export function progressOf(update: UpdateStatus | null | undefined, asked?: Asked) {
  if (isGoing(update)) return 'going'
  if (asked && (update?.at ?? 0) === asked.last) return asked.late ? 'late' : 'going'
  if (update?.state === 'failed') return 'failed'
  return update?.state === 'done' ? 'done' : 'none'
}
