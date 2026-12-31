const MB = 1024 ** 2

/** The MB of a size that a person typed in GB, or nothing if it is not a size. */
export function mbOf(text: string): number | undefined {
  const plain = text.trim().replace(',', '.')
  if (!/^\d+(\.\d+)?$/.test(plain)) return undefined
  return Math.round(Number(plain) * 1024) || undefined
}

/** Exact enough to become the same MB again. */
export const gbOf = (mb: number): string => String(Number((mb / 1024).toFixed(4)))

/** In percent, for the bar. */
export const shareOf = (bytes: number, alertMb: number): number =>
  Math.min(100, Math.round((bytes / (alertMb * MB)) * 100))
