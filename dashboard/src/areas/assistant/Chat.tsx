import { useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useEffect, useRef, useState } from 'react'
import { client } from '../../api/client'
import type { Answered, Step } from '../../api/schema'
import { Button, Problem } from '../../ui'
import { TextArea } from '../../ui/fields'
import { type Turn, toSend } from './talk'

/** Nothing of it is saved. It is gone when the page is closed. */
export function Chat({ team_id }: { team_id: string }) {
  const [turns, setTurns] = useState<Turn[]>([])
  const [text, setText] = useState('')
  const [error, setError] = useState<unknown>()
  const running = useRef<AbortController>(undefined)
  const [busy, setBusy] = useState(false)
  const queries = useQueryClient()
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
    <div className="flex flex-col gap-4">
      {turns.length > 0 && (
        <ol aria-label="Conversation" className="flex flex-col gap-4">
          {turns.map(({ question, answer }, number) => (
            <li key={number} className="flex flex-col gap-2">
              <p className="rounded-md border border-line bg-panel px-4 py-3 wrap-anywhere whitespace-pre-wrap">
                {question}
              </p>
              {answer && (
                <div className="flex flex-col gap-2 px-4">
                  <Steps steps={answer.steps} />
                  {/* Only as text: links and pictures from a model could lead anywhere. */}
                  <p className="wrap-anywhere whitespace-pre-wrap">{answer.text}</p>
                </div>
              )}
            </li>
          ))}
        </ol>
      )}
      <output className="text-muted empty:hidden">
        {busy && 'Working on it. This can take a minute.'}
      </output>
      <form
        className="flex flex-col gap-3"
        onSubmit={(event) => {
          event.preventDefault()
          void ask()
        }}
      >
        <TextArea
          label="Your question"
          hint="Such as: Why did my last deploy fail? It can be wrong, so check what matters."
          className="rounded-sm border border-line-strong bg-panel px-3 py-1.5 disabled:opacity-60"
          rows={3}
          spellCheck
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
        <Problem error={error} />
        <div className="flex gap-2">
          <Button type="submit" disabled={busy || !text.trim()}>
            Ask
          </Button>
          {busy && (
            <Button look="plain" onClick={() => running.current?.abort()}>
              Stop
            </Button>
          )}
          {!busy && turns.length > 0 && (
            <Button look="plain" onClick={() => setTurns([])}>
              New conversation
            </Button>
          )}
        </div>
      </form>
    </div>
  )
}

function Steps({ steps }: { steps: Step[] }) {
  if (steps.length === 0) return null
  return (
    <ul aria-label="What it did" className="flex flex-col gap-1 text-muted">
      {steps.map((step, number) => (
        <li key={number} className="wrap-anywhere">
          {inWords(step)} <code className="font-mono">{step.operation}</code>
          {step.plan_id && (
            <>
              {'. '}
              <Link
                to="/approvals/$planId"
                params={{ planId: step.plan_id }}
                className="text-text underline"
              >
                Look at it and decide
              </Link>
            </>
          )}
        </li>
      ))}
    </ul>
  )
}

function inWords({ changes, failed, plan_id }: Step): string {
  if (plan_id) return 'Waits for approval:'
  if (failed) return 'Did not work:'
  return changes ? 'Changed:' : 'Read:'
}
