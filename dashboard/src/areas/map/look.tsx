import { CircleCheck, CircleDashed, CircleX, LoaderCircle } from 'lucide-react'
import type { ReactNode } from 'react'
import type { Look } from '../../ui/Status'

const LOOKS = {
  live: [CircleCheck, 'text-live'],
  building: [LoaderCircle, 'text-building'],
  failed: [CircleX, 'text-failed'],
  asleep: [CircleDashed, 'text-asleep'],
} as const

export function StateIcon({ look, size = 16 }: { look: Look; size?: number }) {
  const [Icon, color] = LOOKS[look]
  return (
    <Icon
      size={size}
      className={`shrink-0 ${color} ${look === 'building' ? 'motion-safe:animate-spin' : ''}`}
    />
  )
}

/** The state with its word, and in grey what is known about it. */
export function StateLine({
  look,
  word,
  children,
}: {
  look: Look
  word: string
  children?: ReactNode
}) {
  return (
    <span className="flex min-w-0 items-center gap-2">
      <StateIcon look={look} />
      <span className={`shrink-0 ${LOOKS[look][1]}`}>{word}</span>
      {children && <span className="truncate text-muted">{children}</span>}
    </span>
  )
}
