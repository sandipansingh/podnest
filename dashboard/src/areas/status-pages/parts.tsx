import type { StatusPage } from '../../api/schema'
import { Status } from '../../ui/Status'

/** The right that every change of a page needs, for the whole team. */
export const EDIT = 'services.update'

export const addressOf = (page: StatusPage) => `${window.location.origin}/status/${page.id}`

export const badgeOf = (page: StatusPage) =>
  `${window.location.origin}/api/v1/status/${page.id}/badge.svg`

export function OnOff({ page }: { page: StatusPage }) {
  return page.on ? <Status look="live">Public</Status> : <Status look="asleep">Switched off</Status>
}
