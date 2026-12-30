import { useEffect, useRef, useState } from 'react'
import { codeOf } from '../../api/client'
import { Button, Planned, Problem } from '../../ui'
import { useLog } from './data'

/** Very long logs make a browser slow, so only the end is drawn at first. */
const LAST = 2_000

export function BuildLog({ id, follow }: { id: string; follow: boolean }) {
  const { lines, error, read } = useLog(id, follow)
  const [all, setAll] = useState(false)
  const box = useRef<HTMLDivElement>(null)
  const atEnd = useRef(true)
  const hidden = all ? 0 : Math.max(0, lines.length - LAST)

  // Stays at the newest line, unless the person has scrolled up to read.
  useEffect(() => {
    if (box.current && atEnd.current) box.current.scrollTop = box.current.scrollHeight
  })

  return (
    <section aria-labelledby="build-log" className="flex flex-col items-start gap-3">
      <h2 id="build-log" className="font-medium">
        Build log
      </h2>
      {codeOf(error) === 'not_built_yet' ? <Planned /> : <Problem error={error} />}
      {hidden > 0 && (
        <Button look="plain" onClick={() => setAll(true)}>
          Show the first {hidden.toLocaleString('en')} lines too
        </Button>
      )}
      {lines.length > 0 ? (
        <div
          ref={box}
          // So that the keyboard can scroll it.
          // oxlint-disable-next-line jsx-a11y/no-noninteractive-tabindex
          tabIndex={0}
          onScroll={({ currentTarget: { scrollTop, scrollHeight, clientHeight } }) => {
            atEnd.current = scrollHeight - scrollTop - clientHeight < 40
          }}
          className="contain-inline-size max-h-[70dvh] w-full overflow-auto rounded-md border border-line bg-panel p-4 font-mono"
        >
          {lines.slice(hidden).map((line, at) => (
            <div
              // Lines are only added at the end.
              key={hidden + at}
              className={`wrap-anywhere whitespace-pre-wrap ${line.stream === 'podnest' ? 'font-medium' : 'text-muted'}`}
            >
              {line.text || ' '}
            </div>
          ))}
        </div>
      ) : (
        !error && (
          <p className="text-muted">
            {!read ? 'Loading…' : follow ? 'Waiting for the first line…' : 'The log is empty.'}
          </p>
        )
      )}
    </section>
  )
}
