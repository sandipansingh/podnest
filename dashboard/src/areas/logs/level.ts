/** Errors and worse, as loggers name them. */
const NAMES = 'error|fatal|panic|critical|crit|alert|emerg'
const NAME = new RegExp(`^(?:${NAMES}|emergency)$`, 'i')
/** Up to here a line says its time and its level. */
const START = 200

/** The time, the time zone and the number of the process, which some programs write first. */
const BEFORE = /^(?:\[?\d[\dT:.,/+-]*Z?\]?\s+|\[?\d[\d-]*\s\d[\d:.,]*\]\s+|UTC\s+|\[\d+\]:?\s+)*/
/** As `ERROR: …`, or in brackets in any letters. */
const LEVEL = new RegExp(
  `^(?:(?:${NAMES.toUpperCase()})(?=[\\s:|]|$)|\\[(?:${NAMES}|${NAMES.toUpperCase()})\\])`,
)
const PAIR = new RegExp(`^(?:[\\w.]+=\\S+\\s+)*(?:level|lvl|severity)="?(?:${NAMES})\\b`, 'i')

/**
 * Whether the line itself says that it is an error. The error output does not: PostgreSQL, nginx and
 * Python write normal lines there. And a word such as "failed" in a text means nothing.
 */
export function isError(text: string): boolean {
  if (text.startsWith('{')) return isErrorJson(text)
  const start = text.slice(0, START)
  return LEVEL.test(start.replace(BEFORE, '')) || PAIR.test(start)
}

function isErrorJson(text: string): boolean {
  let line: Record<string, unknown>
  try {
    line = JSON.parse(text)
  } catch {
    return false
  }
  const level = line.level ?? line.severity ?? line.lvl
  // Node's pino counts: 50 is an error, 60 is fatal.
  return typeof level === 'number' ? level >= 50 : typeof level === 'string' && NAME.test(level)
}
