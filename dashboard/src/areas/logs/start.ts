import type { Filter, LogLines } from './lines'

/** So many old lines come first. `FIRST_LINES` in crates/api/src/routes/services/logs.rs. */
const FIRST = 1_000

const time = new Intl.DateTimeFormat('en-GB', {
  day: 'numeric',
  month: 'short',
  hour: '2-digit',
  minute: '2-digit',
  second: '2-digit',
})

type Lines = Pick<LogLines, 'total' | 'dropped' | 'waiting' | 'oldest'>

/**
 * Says from when on there are lines, if somebody looks for something that can be older. The server
 * sends only the last lines of a log, and a filter looks through nothing else.
 */
export function startText(lines: Lines, { since, search }: Filter): string | undefined {
  const { oldest, total, dropped, waiting } = lines
  // Then it is the whole log.
  if (oldest === undefined || total + dropped + waiting < FIRST) return undefined
  if (search.trim() === '' && (since === null || since >= oldest)) return undefined
  return `The lines here start at ${time.format(oldest)}. What was written before is not searched.`
}
