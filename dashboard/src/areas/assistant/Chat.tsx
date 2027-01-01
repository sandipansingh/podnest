import { useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { ArrowRight, Bot, CircleX, Clock, Eye, LoaderCircle, Pencil } from 'lucide-react'
import { useEffect, useId, useRef, useState } from 'react'
import { client } from '../../api/client'
import type { Answered, Step } from '../../api/schema'
import { Button, buttonLook, Problem } from '../../ui'
import { box } from '../../ui/fields'
import { Face } from '../teams/parts'
import { type Turn, toSend } from './talk'

/** Nothing of it is saved. It is gone when the page is closed. */
export function Chat({ team_id }: { team_id: string }) {
  const [turns, setTurns] = useState<Turn[]>([])
  const [text, setText] = useState('')
  const [error, setError] = useState<unknown>()
  const running = useRef<AbortController>(undefined)
  const [busy, setBusy] = useState(false)
  const queries = useQueryClient()
  const id = useId()
  const field = useRef<HTMLTextAreaElement>(null)
  const newest = useRef<HTMLLIElement>(null)
  useEffect(() => {
    // To the question, so that a long answer is read from its start.
    if (turns.length > 0) newest.current?.scrollIntoView({ block: 'start' })
  }, [turns])
  // Leaving the page stops it too.
  useEffect(() => () => running.current?.abort(), [])

  const ask = async () => {
    const question = text.trim()
    // A double click comes before the button is disabled, and every question can cost money.
    if (!question || running.current) return
    const stop = new AbortController()
    running.current = stop
    setBusy(true)
    setError(undefined)
    setText('')
    setTurns((now) => [...now, { question }])
    try {
      const { data } = await client.POST('/assistant/ask', {
        body: { team_id, messages: toSend(turns, question) },
        signal: stop.signal,
      })
      // Without `?plan=true`, a person's question is always answered.
      const answer = data as unknown as Answered
      setTurns((now) => [...now.slice(0, -1), { question, answer }])
      if (answer.steps.some((step) => step.changes)) await queries.invalidateQueries()
    } catch (problem) {
      setTurns((now) => now.slice(0, -1))
      setText(question)
      setError(
        stop.signal.aborted
          ? new Error('Stopped. What it did before that stays, see History.')
          : problem,
      )
    } finally {
      running.current = undefined
      setBusy(false)
    }
  }

  return (
    <div className="flex min-h-[calc(100dvh-13rem)] min-w-0 flex-col rounded-lg border border-line bg-panel shadow-card">
      <div className="flex flex-1 flex-col gap-6 p-4 md:p-6">
        {turns.length === 0 && (
          <Ideas
            choose={(idea) => {
              setText(idea)
              field.current?.focus()
            }}
          />
        )}
        {turns.length > 0 && (
          <ol aria-label="Conversation" className="flex flex-col gap-6">
            {turns.map(({ question, answer }, number) => (
              <li
                key={number}
                ref={number === turns.length - 1 ? newest : undefined}
                className="flex scroll-mt-20 flex-col gap-6"
              >
                <p className="max-w-[85%] self-end rounded-lg border border-line bg-raised px-4 py-2.5 wrap-anywhere whitespace-pre-wrap">
                  {question}
                </p>
                {answer && (
                  <div className="flex gap-3">
                    <Face icon={Bot} />
                    <div className="flex min-w-0 flex-1 flex-col gap-3 pt-1">
                      <Steps steps={answer.steps} />
                      {/* Only as text: links and pictures from a model could lead anywhere. */}
                      <p className="max-w-prose wrap-anywhere whitespace-pre-wrap">{answer.text}</p>
                    </div>
                  </div>
                )}
              </li>
            ))}
          </ol>
        )}
        <output className="flex items-center gap-3 text-muted empty:hidden">
          {busy && (
            <>
              <LoaderCircle size={16} aria-hidden="true" className="motion-safe:animate-spin" />
              Working on it. This can take a minute.
            </>
          )}
        </output>
      </div>
      <form
        className="sticky bottom-0 flex flex-col gap-3 rounded-b-lg border-t border-line bg-panel p-4"
        onSubmit={(event) => {
          event.preventDefault()
          void ask()
        }}
      >
        <Problem error={error} />
        <label htmlFor={id} className="sr-only">
          Your question
        </label>
        <textarea
          id={id}
          ref={field}
          aria-describedby={`${id}-note`}
          className={`resize-none py-2.5 ${box}`}
          rows={2}
          placeholder="Ask about your projects, or say what to change"
          disabled={busy}
          value={text}
          onChange={(event) => setText(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing) {
              event.preventDefault()
              void ask()
            }
          }}
        />
        <div className="flex flex-wrap items-center justify-between gap-2">
          <p id={`${id}-note`} className="text-muted">
            It can be wrong, so check what matters.
          </p>
          <div className="ml-auto flex gap-2">
            {!busy && turns.length > 0 && (
              <Button look="quiet" onClick={() => setTurns([])}>
                New conversation
              </Button>
            )}
            {busy && (
              <Button look="warn-soft" onClick={() => running.current?.abort()}>
                Stop
              </Button>
            )}
            <Button type="submit" disabled={busy || !text.trim()}>
              Ask
            </Button>
          </div>
        </div>
      </form>
    </div>
  )
}

const IDEAS = [
  'Why did my last deploy fail?',
  'Which of my apps are not running?',
  'When was the last backup of each database?',
]

/** For an empty conversation. A click only fills in the question, because each one can cost money. */
function Ideas({ choose }: { choose: (idea: string) => void }) {
  return (
    <div className="m-auto flex w-full max-w-md flex-col items-center gap-5 py-6">
      <Face icon={Bot} large />
      <div className="text-center">
        <h2 className="text-base font-semibold">What do you want to know?</h2>
        <p className="text-muted">
          It looks at your projects, logs and settings. A risky change waits until a person approves
          it.
        </p>
      </div>
      <ul aria-label="Ideas" className="flex w-full flex-col gap-2">
        {IDEAS.map((idea) => (
          <li key={idea}>
            <button
              type="button"
              className="flex w-full cursor-pointer items-center justify-between gap-3 rounded-md border border-line bg-raised px-4 py-2.5 text-left transition-colors hover:border-line-strong hover:bg-selected"
              onClick={() => choose(idea)}
            >
              {idea}
              <ArrowRight size={16} aria-hidden="true" className="shrink-0 text-muted" />
            </button>
          </li>
        ))}
      </ul>
    </div>
  )
}

function Steps({ steps }: { steps: Step[] }) {
  if (steps.length === 0) return null
  return (
    <ul
      aria-label="What it did"
      className="divide-y divide-line rounded-md border border-line bg-raised"
    >
      {steps.map((step, number) => {
        const Icon = iconOf(step)
        return (
          <li key={number} className="flex flex-wrap items-center gap-x-4 gap-y-2 px-3 py-2">
            <span className="flex min-w-0 items-start gap-2.5 text-muted">
              <Icon size={16} aria-hidden="true" className="mt-0.5 shrink-0" />
              <span className="wrap-anywhere">
                {inWords(step)} <code className="font-mono">{step.operation}</code>
              </span>
            </span>
            {step.plan_id && (
              <Link
                to="/approvals/$planId"
                params={{ planId: step.plan_id }}
                className={`ml-auto ${buttonLook('plain')}`}
              >
                Look at it and decide
              </Link>
            )}
          </li>
        )
      })}
    </ul>
  )
}

function iconOf({ changes, failed, plan_id }: Step) {
  if (plan_id) return Clock
  if (failed) return CircleX
  return changes ? Pencil : Eye
}

function inWords({ changes, failed, plan_id }: Step): string {
  if (plan_id) return 'Waits for approval:'
  if (failed) return 'Did not work:'
  return changes ? 'Changed:' : 'Read:'
}
