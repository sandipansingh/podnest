const usual = [15, 30, 60, 180, 720, 1440, 10_080]

/** Such as `1 hour` or `90 minutes`. */
export function timeOf(minutes: number) {
  const [count, unit] =
    minutes % 1440 === 0
      ? [minutes / 1440, 'day']
      : minutes % 60 === 0
        ? [minutes / 60, 'hour']
        : [minutes, 'minute']
  return `${count} ${unit}${count === 1 ? '' : 's'}`
}

/** What to choose from, with the time that is saved, which the API or an AI tool may have set. */
export const timesFor = (saved: number | null | undefined) =>
  [...new Set(saved ? [...usual, saved] : usual)].toSorted((a, b) => a - b)
