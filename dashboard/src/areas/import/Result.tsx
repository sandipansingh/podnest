import { Link, useParams } from '@tanstack/react-router'
import { api } from '../../api/client'
import type { Import } from '../../api/schema'
import { buttonLook, Load, Panel, Screen } from '../../ui'
import { type Look, Status } from '../../ui/Status'
import { Trail } from '../projects/tabs'
import { countInWords } from './found'
import { Items } from './Items'

export default function Result() {
  const { importId = '' } = useParams({ strict: false }) as { importId?: string }
  const found = api.useQuery(
    'get',
    '/imports/{id}',
    { params: { path: { id: importId } } },
    { refetchInterval: ({ state }) => (state.data?.state === 'waiting' ? 5_000 : false) },
  )
  return (
    <>
      <Trail
        steps={[
          { to: '/projects', title: 'Projects' },
          { to: '/import', title: 'Import' },
        ]}
      />
      <Load query={found}>
        {(result) => (
          <Screen
            title={`Import from ${result.from}`}
            status={<State state={result.state} />}
            actions={
              result.state === 'done' && (
                <Link to="/projects" className={buttonLook()}>
                  Open projects
                </Link>
              )
            }
          >
            <What result={result} />
            <Items items={result.items} />
          </Screen>
        )}
      </Load>
    </>
  )
}

const STATES: Record<string, { look: Look; word: string; about: string }> = {
  waiting: {
    look: 'building',
    word: 'Waiting',
    about: 'Nothing was created yet. It waits until somebody approves it.',
  },
  rejected: {
    look: 'asleep',
    word: 'Turned down',
    about: 'It was turned down. Nothing was created.',
  },
  expired: {
    look: 'asleep',
    word: 'Too late',
    about: 'Nobody approved it in time. Nothing was created.',
  },
  failed: {
    look: 'failed',
    word: 'Failed',
    about: 'It could not be carried out. Nothing was created.',
  },
  undone: {
    look: 'asleep',
    word: 'Undone',
    about: 'This import was undone. What it had created is gone.',
  },
}

function State({ state }: { state: string }) {
  if (state === 'done') return <Status look="live">Done</Status>
  const { look, word } = STATES[state] ?? { look: 'asleep', word: state }
  return <Status look={look}>{word}</Status>
}

function What({ result }: { result: Import }) {
  if (result.state !== 'done') {
    return (
      <Panel>
        <output>{STATES[result.state]?.about ?? result.state}</output>
      </Panel>
    )
  }
  return (
    <Panel>
      <output className="font-medium">It created {countInWords(result.items)}.</output>
      <p className="text-muted">
        Nothing is deployed yet. Check each app, then deploy it from its own page. You can undo the
        whole import under{' '}
        <Link to="/history" className="text-text underline">
          History
        </Link>
        .
      </p>
    </Panel>
  )
}
