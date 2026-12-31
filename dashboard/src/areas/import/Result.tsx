import { Link, useParams } from '@tanstack/react-router'
import { api } from '../../api/client'
import type { Import } from '../../api/schema'
import { Load, Screen } from '../../ui'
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
    <div>
      <Trail
        steps={[
          { to: '/projects', title: 'Projects' },
          { to: '/import', title: 'Import' },
        ]}
      />
      <Load query={found}>
        {(result) => (
          <Screen title={`Import from ${result.from}`}>
            <State result={result} />
            <Items items={result.items} />
          </Screen>
        )}
      </Load>
    </div>
  )
}

const OTHERS: Record<string, string> = {
  waiting: 'Nothing was created yet. It waits until somebody approves it.',
  rejected: 'It was turned down. Nothing was created.',
  expired: 'Nobody approved it in time. Nothing was created.',
  failed: 'It could not be carried out. Nothing was created.',
  undone: 'This import was undone. What it had created is gone.',
}

function State({ result }: { result: Import }) {
  if (result.state !== 'done') return <output>{OTHERS[result.state] ?? result.state}</output>
  return (
    <div className="flex flex-col gap-2">
      <output>Done. It created {countInWords(result.items)}.</output>
      <p className="text-muted">
        Nothing is deployed yet. Check each app, then deploy it from its own page. You can undo the
        whole import under{' '}
        <Link to="/history" className="underline">
          History
        </Link>
        .
      </p>
      <Link to="/projects" className="self-start underline">
        Open projects
      </Link>
    </div>
  )
}
