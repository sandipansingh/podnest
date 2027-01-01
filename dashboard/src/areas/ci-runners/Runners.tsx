import { Link } from '@tanstack/react-router'
import { TriangleAlert } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { CiRunner } from '../../api/schema'
import { Button, Empty, Load, Problem, Screen } from '../../ui'
import { Section } from '../../ui/Card'
import { Confirm, offerUndo } from '../../ui/changes'
import { Status } from '../../ui/Status'
import { type Column, List, Row, Table } from '../../ui/Table'
import { Tile } from '../../ui/Tile'
import { useConnections } from '../connections/data'
import { useRefresh } from '../projects/data'
import { useServers } from '../servers/data'
import { RunnerForm } from './RunnerForm'
import { limitsOf, START, stateOf } from './setup'

type Shown = CiRunner & { server: string }
type Open = { what: 'new' } | { what: 'change' | 'delete'; runner: CiRunner }

const columns: Column<Shown>[] = [
  {
    title: 'Repository',
    cell: ({ repo, label }) => (
      <span className="flex items-center gap-3">
        <Tile of={['github']} size="small" />
        <span>
          <span className="block">{repo}</span>
          <span className="block font-normal text-muted">
            Label: <span className="font-mono">{label}</span>
          </span>
        </span>
      </span>
    ),
  },
  {
    title: 'Status',
    cell: (runner) => {
      const { look, word } = stateOf(runner)
      return <Status look={look}>{word}</Status>
    },
  },
  { title: 'Server', wideOnly: true, cell: ({ server }) => server },
  { title: 'Jobs at once', wideOnly: true, cell: ({ at_once }) => at_once },
  { title: 'Each job gets', wideOnly: true, cell: limitsOf },
]

/** Runs the jobs of GitHub Actions on own servers. */
export default function Runners() {
  const may = useCan()('ci_runners.update')
  const [open, setOpen] = useState<Open>()
  const connections = useConnections()
  const github = connections.data?.filter(
    ({ kind, provider }) => kind === 'git' && provider === 'github',
  )
  const close = () => setOpen(undefined)
  return (
    <Screen
      title="GitHub runners"
      status={<Status look="asleep">Experimental</Status>}
      about="Run the GitHub Actions jobs of your repositories on your own servers."
      actions={
        may &&
        github &&
        github.length > 0 && <Button onClick={() => setOpen({ what: 'new' })}>Add runner</Button>
      }
    >
      {may ? (
        <>
          <p className="flex gap-3 rounded-lg border border-line bg-panel px-5 py-4 shadow-card">
            <TriangleAlert size={20} className="shrink-0 text-building" />
            <span>
              The workflows of a repository run code on your server. Everyone who can push to the
              repository can run their own programs there. Add only repositories you trust.
            </span>
          </p>
          <Problem error={connections.error} />
          {github?.length === 0 && (
            <Empty>
              Runners need a connection to GitHub.{' '}
              <Link to="/connections" className="text-text underline">
                Connect GitHub
              </Link>
            </Empty>
          )}
          <All open={setOpen} />
          <HowTo />
        </>
      ) : (
        <Empty>Only an Owner of the first team can see and change these runners.</Empty>
      )}
      {github && open?.what === 'new' && <RunnerForm connections={github} close={close} />}
      {github && open?.what === 'change' && (
        <RunnerForm saved={open.runner} connections={github} close={close} />
      )}
      {open?.what === 'delete' && <Delete runner={open.runner} close={close} />}
    </Screen>
  )
}

function All({ open }: { open: (open: Open) => void }) {
  const runners = api.useQuery('get', '/ci-runners', {}, { refetchInterval: 15_000 })
  const servers = useServers()
  return (
    <Load query={runners}>
      {(all) => (
        <>
          {all
            .filter(({ problem }) => problem)
            .map(({ id, repo, problem }) => (
              <Problem key={id} error={new Error(`${repo}: ${problem}`)} />
            ))}
          <Table
            label="Runners"
            empty="There are no runners yet."
            rows={all.map((runner) => ({
              ...runner,
              server: servers.data?.find(({ id }) => id === runner.server_id)?.name ?? '',
            }))}
            id={({ id }) => id}
            columns={columns}
            actions={(runner) => buttons(runner, open)}
          />
        </>
      )}
    </Load>
  )
}

const buttons = (runner: CiRunner, open: (open: Open) => void) => (
  <>
    <Button
      look="plain"
      aria-label={`Change ${runner.repo}`}
      onClick={() => open({ what: 'change', runner })}
    >
      Change
    </Button>
    <Button
      look="danger-soft"
      aria-label={`Delete ${runner.repo}`}
      onClick={() => open({ what: 'delete', runner })}
    >
      Delete
    </Button>
  </>
)

const HowTo = () => (
  <Section title="Use a runner">
    <List label="Use a runner">
      <Row
        title="Name it in the workflow"
        about={
          <>
            Write <span className="font-mono text-text">runs-on: [self-hosted, {START.label}]</span>{' '}
            in the job, with the label of your runner.
          </>
        }
      />
      <Row
        title="What a job gets"
        about="A container of its own, which is deleted afterwards. A job lasts 6 hours at most."
      />
      <Row
        title="What does not work"
        about="Jobs that need Docker, and jobs for pull requests from forks."
      />
      <Row
        title="What GitHub has to allow"
        about="Your Podnest app at GitHub needs two more permissions: Actions (read) and Administration (write)."
      />
    </List>
  </Section>
)

function Delete({ runner: { id, repo }, close }: { runner: CiRunner; close: () => void }) {
  const refresh = useRefresh()
  const remove = api.useMutation('delete', '/ci-runners/{id}', {
    onSuccess: async (answer) => {
      offerUndo(`The runner for ${repo} was deleted.`, answer)
      close()
      await refresh()
    },
  })
  return (
    <Confirm
      look="danger"
      title={`Delete the runner for ${repo}?`}
      action="Delete runner"
      pending={remove.isPending}
      error={remove.error}
      onConfirm={() => remove.mutate({ params: { path: { id } } })}
      close={close}
    >
      <p>Its jobs that run now are stopped. New ones wait at GitHub until a runner takes them.</p>
    </Confirm>
  )
}
