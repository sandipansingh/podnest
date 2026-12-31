const DAY = 24 * 60 * 60 * 1000

/** Reads the choice of the form, a number of days or `never`. */
export function expiryOf(choice: string, now: number): number | null {
  if (choice === 'never') return null
  const days = Number(choice)
  if (!(days > 0)) throw new Error('Choose how long the key works.')
  return now + days * DAY
}

export const isOver = (expires_at: number | null | undefined, now: number) =>
  typeof expires_at === 'number' && expires_at <= now
