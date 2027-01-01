import type { RoomToSave, RoomyApp } from '../../api/schema'
import { bytes } from '../usage/usage'

const MB = 1024 ** 2

/** What was seen, and what to do about it. */
export function findings({ unvisited, memory }: RoomyApp): { what: string; todo: string }[] {
  const found = []
  if (unvisited) {
    const { days, requests, memory_bytes } = unvisited
    const uses = memory_bytes == null ? '' : ` It uses ${bytes(memory_bytes)} of memory.`
    const programs =
      requests > 0
        ? ` Programs asked ${requests.toLocaleString('en')} times, such as search engines or users of an API.`
        : ''
    found.push({
      what: `No person opened a page in ${days} days.${uses}${programs}`,
      todo: 'If nobody needs it, stop it or let it sleep.',
    })
  }
  if (memory) {
    const { limit_mb, most_mb, enough_mb, days } = memory
    found.push({
      what: `It may use ${bytes(limit_mb * MB)} of memory, but never used more than ${bytes(most_mb * MB)} in ${days} days.`,
      todo: `A limit of ${bytes(enough_mb * MB)} is enough. This frees nothing today. It stops the app from taking more when something goes wrong.`,
    })
  }
  return found
}

/** What Podnest could not judge, if anything. */
export function unknown({ running, measured, counted }: RoomToSave): string[] {
  const said = []
  if (measured < running) {
    said.push(
      `Memory: ${measured} of ${running} running apps were measured for at least 7 days. Monitoring has to be on.`,
    )
  }
  if (counted < running) {
    said.push(
      `Visitors: ${counted} of ${running} running apps counted them for at least 14 days. Switch it on in the Visitors tab of an app.`,
    )
  }
  return said
}
