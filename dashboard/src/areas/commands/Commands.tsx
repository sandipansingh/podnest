import { useEffect, useRef, useState } from 'react'
import { api } from '../../api/client'
import type { Service } from '../../api/schema'
import { Button, Empty, Field, Load, Problem, Submit } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm } from '../../ui/changes'
import { focus, TextArea } from '../../ui/fields'
import { Status } from '../../ui/Status'
import { List } from '../../ui/Table'
import { When } from '../deploys/parts'
import { useRefresh } from '../projects/data'
import { type CommandRun, factsOf, isOpen, mayStop, silence, STATES } from './command'

/** One command in a fresh copy of an app, with those that ran before. */
export function Commands({ app }: { app: Service }) {
  const [asking, setAsking] = useState(false)
  // The one that was just started shows what it writes by itself.
  const [shown, setShown] = useState<string>()
  const runs = api.useQuery(
    'get',
    '/services/{id}/commands',
    { params: { path: { id: app.id }, query: { limit: 50 } } },
    { refetchInterval: ({ state }) => (state.data?.items.some(isOpen) ? 2_000 : 30_000) },
  )
  return (
    <Section
      title="Run a command once"
      about="In a fresh copy of the live app, such as a database migration. The app itself keeps running."
      actions={
        runs.data &&
        !asking && (
          <Button look="go-soft" onClick={() => setAsking(true)}>
            Run a command
          </Button>
        )
      }
    >
      {asking && <Ask app={app} close={() => setAsking(false)} started={setShown} />}
      <Load query={runs}>
        {({ items }) =>
          items.length === 0 ? (
            !asking && <Empty>No command ran in a copy of this app yet.</Empty>
          ) : (
            <List label="Commands that ran once">
              {items.map((run) => (
                <Run
                  key={run.id}
                  serviceId={app.id}
                  run={run}
                  open={shown === run.id}
                  toggle={() => setShown(shown === run.id ? undefined : run.id)}
                />
              ))}
            </List>
          )
        }
      </Load>
    </Section>
  )
}

type AskProps = { app: Service; close: () => void; started: (id: string) => void }

function Ask({ app, close, started }: AskProps) {
  const refresh = useRefresh()
  // A double click comes before the button is switched off.
  const sent = useRef(false)
  const start = api.useMutation('post', '/services/{id}/commands', {
    onSuccess: async (answer) => {
      if ('id' in answer) started(answer.id)
      close()
      await refresh()
    },
    onError: () => {
      sent.current = false
    },
  })
  return (
    <form
      className="flex max-w-md flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        if (sent.current) return
        sent.current = true
        const form = new FormData(event.currentTarget)
        const command = String(form.get('command'))
        const limit_minutes = Number(form.get('limit_minutes'))
        start.mutate({ params: { path: { id: app.id } }, body: { command, limit_minutes } })
      }}
    >
      <TextArea
        ref={focus}
        label="Command"
        name="command"
        required
        rows={2}
        placeholder="npm run migrate"
        hint="Runs in /bin/sh, with the env vars and volumes of the app. It stays in the history, so use an env var for a secret. A planned backup of the volumes stops it."
        error={start.error}
      />
      <Field
        label="Stop it after (minutes)"
        name="limit_minutes"
        type="number"
        required
        min={1}
        max={1440}
        defaultValue={60}
        error={start.error}
      />
      <Problem error={start.error} fields={['command', 'limit_minutes']} />
      <div className="flex gap-2">
        <Submit pending={start.isPending}>Run command</Submit>
        <Button look="plain" onClick={close}>
          Cancel
        </Button>
      </div>
    </form>
  )
}

type RunProps = { serviceId: string; run: CommandRun; open: boolean; toggle: () => void }

function Run({ serviceId, run, open, toggle }: RunProps) {
  const refresh = useRefresh()
  const [asked, setAsked] = useState(false)
  const stop = api.useMutation('post', '/services/{id}/commands/{item}/stop', {
    onSuccess: async () => {
      setAsked(false)
      await refresh()
    },
  })
  const { word, look } = STATES[run.state]
  const facts = factsOf(run)
  return (
    <li className="flex flex-col gap-3 px-4 py-3">
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
        <div className="flex min-w-0 flex-col gap-1">
          <code className="font-mono whitespace-pre-wrap wrap-anywhere">{run.command}</code>
          <p className="text-muted">
            <When at={run.created_at} />
            {facts && ` · ${facts}`}
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Status look={look}>{word}</Status>
          {mayStop(run) && (
            <Button
              look="warn-soft"
              aria-label={`Stop ${run.command}`}
              onClick={() => setAsked(true)}
            >
              Stop
            </Button>
          )}
          <Button
            look="plain"
            aria-label={`Output of ${run.command}`}
            aria-expanded={open}
            onClick={toggle}
          >
            Output
          </Button>
        </div>
      </div>
      {run.message && <p className="text-muted wrap-anywhere">{run.message}</p>}
      {open && <Output serviceId={serviceId} run={run} />}
      {asked && mayStop(run) && (
        <Confirm
          look="warn"
          title="Stop this command?"
          action="Stop command"
          pending={stop.isPending}
          error={stop.error}
          onConfirm={() => stop.mutate({ params: { path: { id: serviceId, item: run.id } } })}
          close={() => setAsked(false)}
        >
          <p>What it did until now stays, so a migration can be left half done.</p>
        </Confirm>
      )}
    </li>
  )
}

/** What it wrote. New lines come by themselves while it runs. */
function Output({ serviceId, run: { id, command } }: { serviceId: string; run: CommandRun }) {
  const query = api.useQuery(
    'get',
    '/services/{id}/commands/{item}',
    { params: { path: { id: serviceId, item: id } } },
    { refetchInterval: ({ state: { data } }) => data && isOpen(data) && 1_000 },
  )
  const lines = useRef<HTMLPreElement>(null)
  // Stays at the end, unless a person scrolled up to read.
  const atEnd = useRef(true)
  useEffect(() => {
    const element = lines.current
    if (element && atEnd.current) element.scrollTop = element.scrollHeight
  })
  return (
    <Load query={query}>
      {(run) =>
        run.output ? (
          <pre
            ref={lines}
            role="log"
            aria-label={`What ${command} wrote`}
            onScroll={({ currentTarget: { scrollTop, scrollHeight, clientHeight } }) => {
              atEnd.current = scrollHeight - scrollTop - clientHeight < 40
            }}
            className="max-h-96 overflow-auto rounded-md border border-line bg-page p-3 font-mono whitespace-pre-wrap wrap-anywhere contain-inline-size"
          >
            {run.output}
          </pre>
        ) : (
          <p className="text-muted">{silence(run)}</p>
        )
      }
    </Load>
  )
}
