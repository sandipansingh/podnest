import type { OutsideSite } from '../../api/schema'
import type { Look } from '../../ui/Status'

export const addressOf = ({ scheme, address, port }: OutsideSite) =>
  `${scheme}://${address}:${port}`

/** 0 is no port, so the server says what is wrong. */
export const portOf = (text: string) => (/^\d{1,5}$/.test(text) ? Math.min(Number(text), 65535) : 0)

export function stateOf(site: Pick<OutsideSite, 'active' | 'problem' | 'checked_at'>): {
  look: Look
  word: string
} {
  if (site.problem) {
    return site.active
      ? { look: 'failed', word: 'Needs a look' }
      : { look: 'building', word: 'Waiting' }
  }
  return site.active ? { look: 'live', word: 'Works' } : { look: 'building', word: 'Checking' }
}
