/** The only colors of the dashboard. They stand for these four, and never without a word. */
export type Look = 'live' | 'building' | 'failed' | 'asleep'

const looks: Record<Look, string> = {
  live: 'bg-live-bg text-live',
  building: 'bg-building-bg text-building',
  failed: 'bg-failed-bg text-failed',
  asleep: 'bg-asleep-bg text-asleep',
}

const words: Record<Look, string> = {
  live: 'text-live',
  building: 'text-building',
  failed: 'text-failed',
  asleep: 'text-asleep',
}

type StatusProps = {
  look: Look
  /** Such as `Live` or `Waiting for DNS`. */
  children: string
  /** Without its ground, for rows and cards that have many. */
  quiet?: boolean
  /** A warning in amber, while nothing is running: its dot does not pulse. */
  still?: boolean
  /** Reads it out when it changes. Give it to one status of a page at most. */
  announce?: string
}

export function Status({ look, children, quiet, still, announce }: StatusProps) {
  return (
    <span
      role={announce ? 'status' : undefined}
      aria-label={announce}
      className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap ${quiet ? words[look] : `rounded-full border border-current/20 px-2.5 py-0.5 text-[13px] font-medium ${looks[look]}`}`}
    >
      <span
        aria-hidden="true"
        className={`size-1.5 rounded-full bg-current ${look === 'building' && !still ? 'motion-safe:animate-pulse' : ''}`}
      />
      {children}
    </span>
  )
}
