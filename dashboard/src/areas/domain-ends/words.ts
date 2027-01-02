import type { DomainRegistration } from '../../api/schema'
import type { Look } from '../../ui/Status'

const DAY = 24 * 60 * 60_000

/** How a registration looks. Podnest sends its messages at the same 30 and 7 days. */
export function stateOf(
  { state, ends_at }: DomainRegistration,
  now: number,
): { look: Look; word: string; why?: string } {
  if (ends_at != null) {
    const why = state === 'failed' ? { why: 'The registry does not answer now.' } : {}
    const days = Math.floor((ends_at - now) / DAY)
    if (ends_at <= now) return { look: 'failed', word: 'Ended', ...why }
    if (days < 7) return { look: 'failed', word: days < 1 ? 'Ends today' : left(days), ...why }
    return { look: days < 30 ? 'building' : 'live', word: left(days), ...why }
  }
  if (!state) return { look: 'asleep', word: 'Not asked yet', why: 'This takes up to an hour.' }
  if (state === 'failed') {
    return { look: 'asleep', word: 'Not known', why: 'The registry does not answer now.' }
  }
  if (state === 'not_registered') {
    return { look: 'asleep', word: 'Not known', why: 'The registry does not know this name.' }
  }
  return { look: 'asleep', word: 'Not known', why: 'The registry of this ending does not tell.' }
}

const left = (days: number) => (days === 1 ? '1 day left' : `${days} days left`)
