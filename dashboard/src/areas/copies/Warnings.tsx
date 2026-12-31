import { warningsOf } from './plan'

/** What a look first has found, inside a `Confirm`. */
export function Warnings({ answer }: { answer: unknown }) {
  const warnings = warningsOf(answer)
  if (warnings.length === 0) return null
  return (
    <ul className="flex max-h-80 list-disc flex-col gap-1 overflow-y-auto pl-5 text-muted">
      {warnings.map((text) => (
        <li key={text} className="break-words">
          {text}
        </li>
      ))}
    </ul>
  )
}
