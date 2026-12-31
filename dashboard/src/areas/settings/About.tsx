import { api } from '../../api/client'
import { Load } from '../../ui'

/** Which version runs, and whether the part that deploys apps is well. */
export function About() {
  const query = api.useQuery('get', '/system/version')
  return (
    <Load query={query}>
      {({ version, engine }) => (
        <>
          <p>Podnest {version}</p>
          {engine.status === 'ok' ? (
            <p className="text-live">Deploys work</p>
          ) : (
            <p className="text-failed">{engine.message ?? 'Deploys do not work right now.'}</p>
          )}
        </>
      )}
    </Load>
  )
}
