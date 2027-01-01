import type { LastCleaning } from '../../api/schema'
import { bytes } from '../usage/usage'

/** What the last cleaning of a server did, in one line. */
export function lastDid({ freed_bytes, versions, used_percent }: LastCleaning): string {
  const parts = [`${bytes(freed_bytes)} more free`]
  if (versions > 0) parts.push(`${versions} old ${versions === 1 ? 'version' : 'versions'} deleted`)
  if (used_percent != null) parts.push(`${used_percent}% full after it`)
  return parts.join(', ')
}

/** A whole number from `least` to `most`, or nothing. */
export function numberIn(text: string, least: number, most: number): number | undefined {
  const number = /^\d+$/.test(text.trim()) ? Number(text) : Number.NaN
  return number >= least && number <= most ? number : undefined
}
