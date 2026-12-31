import { Check, Copy as CopyIcon, X } from 'lucide-react'
import { type ReactNode, useEffect, useState } from 'react'
import { Button } from '.'

type Props = {
  text: string
  /** What it copies, such as `the command`. For screen readers. */
  label: string
  /** The word on the button, such as `Copy all`. */
  children?: ReactNode
  className?: string
}

/** Copies a text, and answers with a green check. Browsers have no clipboard without HTTPS. */
export function CopyButton({ text, label, children = 'Copy', className = '' }: Props) {
  const [answer, setAnswer] = useState<{ good: boolean }>()
  useEffect(() => {
    if (!answer) return
    const back = setTimeout(() => setAnswer(undefined), 2_000)
    return () => clearTimeout(back)
  }, [answer])
  if (!navigator.clipboard) return null
  const good = answer?.good
  const Icon = good === undefined ? CopyIcon : good ? Check : X
  const look =
    good === undefined ? '' : good ? 'border-live/50! text-live' : 'border-failed/50! text-failed'
  return (
    <>
      <Button
        look="plain"
        aria-label={`Copy ${label}`}
        className={`shrink-0 ${look} ${className}`}
        onClick={() =>
          navigator.clipboard.writeText(text).then(
            () => setAnswer({ good: true }),
            () => setAnswer({ good: false }),
          )
        }
      >
        <Icon key={String(good)} size={16} className={answer && 'motion-safe:animate-pop'} />
        {/* All words lie on each other, so that the button never changes its width. */}
        <span className="grid text-left *:col-start-1 *:row-start-1">
          <span className={answer && 'invisible'}>{children}</span>
          <span aria-hidden="true" className={answer ? undefined : 'invisible'}>
            {good === false ? 'Failed' : 'Copied'}
          </span>
        </span>
      </Button>
      <output className="sr-only">
        {answer && (good ? 'Copied' : 'It was not copied. Select the text and copy it.')}
      </output>
    </>
  )
}

/** Text to use somewhere else, in a box with a button to copy it. A click selects all of it. */
export function Copy({ text, label }: { text: string; label: string }) {
  return (
    <div className="flex min-h-10 w-full items-center justify-between gap-3 rounded-md border border-line bg-page py-1 pr-1 pl-3">
      <code className="min-w-0 font-mono text-[13px] wrap-anywhere select-all">{text}</code>
      <CopyButton text={text} label={label} />
    </div>
  )
}
