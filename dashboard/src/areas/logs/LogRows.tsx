import { type ReactNode, useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { LogLine, Stream } from '../../api/schema'
import { Button } from '../../ui'
import { isError } from './level'
import type { Filter, LogLines } from './lines'
import { parts, rowsInView } from './rows'

/** The height of one row in pixels. All are the same, so that only those in view are drawn. */
const ROW = 26
const EXTRA = 20
/** A longer line is cut in the list, and shown as a whole when asked for. */
const LONGEST = 2_000

const clock = new Intl.DateTimeFormat('en-GB', {
  hour: '2-digit',
  minute: '2-digit',
  second: '2-digit',
})

const PLAIN = 'text-text/85 hover:bg-raised'
const LOOKS: Record<Stream, string> = {
  out: PLAIN,
  err: PLAIN,
  podnest: 'font-semibold hover:bg-raised',
}
const ERROR = 'bg-failed/6 text-text/85 hover:bg-failed/12'

const day = new Intl.DateTimeFormat('en-GB', { day: 'numeric', month: 'short', year: 'numeric' })

type Props = {
  lines: Pick<LogLines, 'shown' | 'shownDropped' | 'sources'>
  filter: Filter
  empty: string
  /** Gives lines that say they are errors a red ground. Not for builds. */
  marksErrors: boolean
  /** Leaves out the word "err". Databases write everything to the error output. */
  hidesErr?: boolean
  /** What stands beside the day, over the lines. */
  children: ReactNode
}

/** The lines that fit the filter. It follows new ones until someone scrolls up. */
export function LogRows({ lines, filter, empty, marksErrors, hidesErr, children }: Props) {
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

  // Neither dropped lines above nor older ones that came there may move what someone is reading.
  const droppedBefore = useRef(0)
  useLayoutEffect(() => {
    const gone = shownDropped - droppedBefore.current
    droppedBefore.current = shownDropped
    if (gone !== 0 && !following && box.current) box.current.scrollTop -= gone * ROW
  }, [shownDropped, following])

  const [first, last] = rowsInView({ ...view, count, row: ROW, extra: EXTRA })
  const manySources = lines.sources.length > 1
  // As wide as the longest name, so that all texts start below each other.
  const sourceWidth = `${Math.min(20, Math.max(...lines.sources.map((name) => name.length))) + 1}ch`
  const top = shown[Math.min(Math.floor(view.top / ROW), count - 1)]
  return (
    <div className="relative flex min-h-0 flex-1 flex-col">
      <div className="flex min-h-9 items-center gap-4 border-b border-line bg-raised px-4 text-[13px] text-muted">
        {top && <span className="shrink-0 font-medium text-text">{day.format(top.at_ms)}</span>}
        {children}
      </div>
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
        className="min-h-0 flex-1 overflow-auto font-mono text-[13px] -outline-offset-2 [font-variant-ligatures:none] [overflow-anchor:none]"
      >
        {count === 0 && <p className="p-4 font-sans text-sm text-muted">{empty}</p>}
        <div className="relative w-max min-w-full" style={{ height: count * ROW }}>
          <ul style={{ transform: `translateY(${first * ROW}px)` }}>
            {shown.slice(first, last).map((line, at) => (
              <li
                key={shownDropped + first + at}
                aria-setsize={count}
                aria-posinset={first + at + 1}
                className={`flex gap-4 border-b border-line/40 px-4 whitespace-pre ${marksErrors && line.stream !== 'podnest' && isError(line.text) ? ERROR : LOOKS[line.stream]}`}
                style={{ height: ROW, lineHeight: `${ROW - 1}px` }}
              >
                <time
                  dateTime={new Date(line.at_ms).toISOString()}
                  title={new Date(line.at_ms).toLocaleString()}
                  className="font-normal text-muted"
                >
                  {clock.format(line.at_ms)}
                </time>
                {manySources && (
                  <span
                    title={line.source}
                    className="shrink-0 truncate font-normal text-muted"
                    style={{ width: sourceWidth }}
                  >
                    {line.source}
                  </span>
                )}
                {line.stream !== 'out' &&
                  !(hidesErr && line.stream === 'err') &&
                  !(manySources && line.stream === line.source) && (
                    <span className="font-normal text-muted">{line.stream}</span>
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
        <Button
          look="plain"
          className="absolute right-5 bottom-4 shadow-over"
          onClick={() => setHeldIn(undefined)}
        >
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
      className="m-auto max-h-[80dvh] w-full max-w-3xl rounded-lg border border-line-strong bg-panel p-6 text-text shadow-over backdrop:bg-page/70"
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
