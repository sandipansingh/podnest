import { useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { LogLine } from '../../api/schema'
import { Button } from '../../ui'
import type { Filter, LogLines } from './lines'
import { parts, rowsInView } from './rows'

/** The height of one row in pixels. All are the same, so that only those in view are drawn. */
const ROW = 20
const EXTRA = 20
/** A longer line is cut in the list, and shown as a whole when asked for. */
const LONGEST = 2_000

const clock = new Intl.DateTimeFormat('en-GB', {
  hour: '2-digit',
  minute: '2-digit',
  second: '2-digit',
})

type Props = { lines: LogLines; filter: Filter; empty: string }

/** The lines that fit the filter. It follows new ones until someone scrolls up. */
export function LogRows({ lines, filter, empty }: Props) {
  const box = useRef<HTMLElement>(null)
  const [view, setView] = useState({ top: 0, height: 0 })
  // The filter in which someone scrolled up. Another filter starts at the newest line again.
  const [heldIn, setHeldIn] = useState<Filter>()
  const following = heldIn !== filter
  const [whole, setWhole] = useState<LogLine>()
  const { shown, shownDropped } = lines
  const count = shown.length

  useEffect(() => {
    const element = box.current
    if (!element) return undefined
    const observer = new ResizeObserver(() => {
      setView({ top: element.scrollTop, height: element.clientHeight })
    })
    observer.observe(element)
    return () => observer.disconnect()
  }, [])

  useLayoutEffect(() => {
    if (following && box.current) box.current.scrollTop = box.current.scrollHeight
  })

  // Dropped lines above must not move what someone is reading.
  const droppedBefore = useRef(0)
  useLayoutEffect(() => {
    const gone = shownDropped - droppedBefore.current
    droppedBefore.current = shownDropped
    if (gone > 0 && !following && box.current) box.current.scrollTop -= gone * ROW
  }, [shownDropped, following])

  const [first, last] = rowsInView({ ...view, count, row: ROW, extra: EXTRA })
  const manySources = lines.sources.length > 1
  return (
    <div className="relative">
      <section
        ref={box}
        aria-label="Log lines"
        // So that the keyboard can scroll it.
        // oxlint-disable-next-line jsx-a11y/no-noninteractive-tabindex
        tabIndex={0}
        onScroll={({ currentTarget: { scrollTop, scrollHeight, clientHeight } }) => {
          setView({ top: scrollTop, height: clientHeight })
          setHeldIn(scrollHeight - scrollTop - clientHeight < ROW ? undefined : filter)
        }}
        className="h-[60dvh] min-h-64 overflow-auto rounded-md border border-line bg-panel font-mono text-xs [font-variant-ligatures:none] [overflow-anchor:none]"
      >
        {count === 0 && <p className="p-4 font-sans text-sm text-muted">{empty}</p>}
        <div className="relative w-max min-w-full" style={{ height: count * ROW }}>
          <ul style={{ transform: `translateY(${first * ROW}px)` }}>
            {shown.slice(first, last).map((line, at) => (
              <li
                key={shownDropped + first + at}
                aria-setsize={count}
                aria-posinset={first + at + 1}
                className="flex gap-3 px-3 whitespace-pre"
                style={{ height: ROW, lineHeight: `${ROW}px` }}
              >
                <time
                  dateTime={new Date(line.at_ms).toISOString()}
                  title={new Date(line.at_ms).toLocaleString()}
                  className="text-muted"
                >
                  {clock.format(line.at_ms)}
                </time>
                {manySources && <span className="text-muted">{line.source}</span>}
                {line.stream !== 'out' && !(manySources && line.stream === line.source) && (
                  <span className="text-muted">{line.stream}</span>
                )}
                <Text text={line.text.slice(0, LONGEST)} search={filter.search} />
                {line.text.length > LONGEST && (
                  <button
                    type="button"
                    className="sticky right-3 cursor-pointer bg-panel font-sans underline"
                    onClick={() => setWhole(line)}
                  >
                    Show the whole line
                  </button>
                )}
              </li>
            ))}
          </ul>
        </div>
      </section>
      {!following && count > 0 && (
        <Button className="absolute right-4 bottom-4" onClick={() => setHeldIn(undefined)}>
          Jump to newest
        </Button>
      )}
      {whole && <WholeLine line={whole} close={() => setWhole(undefined)} />}
    </div>
  )
}

function Text({ text, search }: { text: string; search: string }) {
  return (
    <bdi dir="ltr">
      {parts(text, search).map((part) =>
        part.found ? (
          <mark key={part.at} className="bg-text text-page">
            {part.text}
          </mark>
        ) : (
          part.text
        ),
      )}
    </bdi>
  )
}

function WholeLine({ line, close }: { line: LogLine; close: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null)
  useEffect(() => dialog.current?.showModal(), [])
  return (
    <dialog
      ref={dialog}
      aria-label="The whole line"
      onClose={close}
      className="m-auto max-h-[80dvh] w-full max-w-3xl rounded-md border border-line-strong bg-panel p-4 text-text"
    >
      <Button look="plain" onClick={() => dialog.current?.close()}>
        Close
      </Button>
      <pre className="mt-4 font-mono text-xs break-all whitespace-pre-wrap [font-variant-ligatures:none]">
        {line.text}
      </pre>
    </dialog>
  )
}
