import { useParams } from '@tanstack/react-router'
import { FlaskConical, Play } from 'lucide-react'
import { useRef, useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Sandbox as SandboxData, SandboxRun } from '../../api/schema'
import { Button, Empty, Field, Load, Problem, Screen } from '../../ui'
import { Facts, Section } from '../../ui/Card'
import { TextArea } from '../../ui/fields'
import { Status } from '../../ui/Status'
import { Trail } from '../../ui/Trail'
import { moves, useRefreshSandboxes } from './data'
import { Ends, Time } from './Sandboxes'
import { Stop } from './Stop'
import { isolationOf, isOpen, runStateOf, stateOf } from './words'

export default function SandboxPage() {
  const { sandboxId: id = '' } = useParams({ strict: false }) as { sandboxId?: string }
  const sandbox = api.useQuery(
    'get',
    '/sandboxes/{id}',
    { params: { path: { id } } },
    { refetchInterval: ({ state }) => (state.data && moves(state.data) ? 1_000 : 5_000) },
  )
  return (
    <>
      <Trail steps={[{ to: '/sandboxes', title: 'Sandboxes' }]} />
      <Load query={sandbox}>{(found) => <Page sandbox={found} />}</Load>
    </>
  )
}

function Page({ sandbox }: { sandbox: SandboxData }) {
  const [stopping, setStopping] = useState(false)
  const can = useCan()
  const { look, word } = stateOf(sandbox)
  const over = sandbox.state === 'ending' || sandbox.state === 'ended'
  return (
    <Screen
      title={sandbox.image}
      icon={
        <span
          aria-hidden="true"
          className="grid size-12 shrink-0 place-items-center rounded-md border border-line-strong/60 bg-selected"
        >
          <FlaskConical size={22} />
        </span>
      }
      status={
        <Status look={look} announce={word}>
          {word}
        </Status>
      }
      about={
        sandbox.message ?? (
          <>
            Started <Time at={sandbox.created_at} />
          </>
        )
      }
      actions={
        !over &&
        can('sandboxes.stop', sandbox) && (
          <Button look="warn-soft" onClick={() => setStopping(true)}>
            Stop
          </Button>
        )
      }
    >
      <Facts
        facts={[
          { title: sandbox.ended_at ? 'Ended' : 'Ends', value: <Ends {...sandbox} /> },
          { title: 'Memory', value: `${sandbox.memory_mb} MB` },
          { title: 'Internet', value: sandbox.internet ? 'Yes' : 'No' },
          { title: 'Separation', value: isolationOf(sandbox) },
        ]}
      />
      {!over && can('sandboxes.run', sandbox) && <Command id={sandbox.id} />}
      <Runs id={sandbox.id} />
      {stopping && <Stop sandbox={sandbox} close={() => setStopping(false)} />}
    </Screen>
  )
}

function Command({ id }: { id: string }) {
  const refresh = useRefreshSandboxes()
  const form = useRef<HTMLFormElement>(null)
  const run = api.useMutation('post', '/sandboxes/{id}/commands', {
    onSuccess: async () => {
      form.current?.reset()
      await refresh()
    },
  })
  return (
    <form
      ref={form}
      aria-label="Run a command"
      className="flex flex-col gap-4 rounded-lg border border-line bg-panel p-5 shadow-card"
      onSubmit={(event) => {
        event.preventDefault()
        const entered = new FormData(event.currentTarget)
        run.mutate({
          params: { path: { id } },
          body: {
            command: String(entered.get('command')),
            seconds: Number(entered.get('seconds')),
          },
        })
      }}
    >
      <TextArea
        label="Command"
        name="command"
        rows={3}
        required
        placeholder={'echo hello > note.txt\ncat note.txt'}
        hint="It runs with sh in the folder /workspace. It is kept in the history, so put no secret in it."
        error={run.error}
        onKeyDown={(event) => {
          if (event.key === 'Enter' && (event.ctrlKey || event.metaKey)) {
            event.preventDefault()
            event.currentTarget.form?.requestSubmit()
          }
        }}
      />
      <div className="flex flex-wrap items-end justify-between gap-3">
        <div className="w-44">
          <Field
            label="Stop it after, seconds"
            name="seconds"
            type="number"
            min={1}
            max={600}
            defaultValue={30}
            required
            error={run.error}
          />
        </div>
        <Button look="go" type="submit" disabled={run.isPending}>
          <Play size={16} />
          Run
        </Button>
      </div>
      <Problem error={run.error} fields={['command', 'seconds']} />
    </form>
  )
}

function Runs({ id }: { id: string }) {
  const runs = api.useQuery(
    'get',
    '/sandboxes/{id}/runs',
    { params: { path: { id }, query: { limit: 50 } } },
    { refetchInterval: ({ state }) => (state.data?.items.some(isOpen) ? 1_000 : 10_000) },
  )
  return (
    <Section title="What ran" about="The last 50, the newest first.">
      <Load query={runs}>
        {({ items }) =>
          items.length === 0 ? (
            <Empty>Nothing ran in it yet.</Empty>
          ) : (
            <ul aria-label="What ran" className="flex flex-col gap-3">
              {items.map((run) => (
                <Run key={run.id} run={run} />
              ))}
            </ul>
          )
        }
      </Load>
    </Section>
  )
}

function What({ run: { kind, state, what } }: { run: SandboxRun }) {
  const code = 'min-w-0 font-mono text-[13px] whitespace-pre-wrap wrap-anywhere'
  if (kind === 'command') return <code className={code}>$ {what}</code>
  const word = kind === 'read' ? 'Read' : state === 'done' ? 'Wrote' : 'Write'
  return (
    <span className="min-w-0">
      {word} <code className={code}>{what}</code>
    </span>
  )
}

function Run({ run }: { run: SandboxRun }) {
  const { look, word } = runStateOf(run)
  return (
    <li className="overflow-hidden rounded-lg border border-line bg-panel contain-inline-size">
      <div className="flex items-start justify-between gap-4 bg-raised px-4 py-3">
        <What run={run} />
        <Status look={look}>{word}</Status>
      </div>
      {run.message && <p className="border-t border-line px-4 py-3 text-failed">{run.message}</p>}
      {/* The message says it too. */}
      {run.exit_code && !run.message ? (
        <p className="border-t border-line px-4 py-3 text-failed">Exit code {run.exit_code}</p>
      ) : null}
      {run.output && (
        // Keyboards need to reach it to scroll.
        <pre
          // oxlint-disable-next-line jsx-a11y/no-noninteractive-tabindex
          tabIndex={0}
          aria-label="What it wrote"
          className="max-h-96 overflow-auto border-t border-line px-4 py-3 font-mono text-[13px] whitespace-pre-wrap wrap-anywhere"
        >
          {run.output}
        </pre>
      )}
    </li>
  )
}
