import { useState } from 'react'
import { api } from '../../api/client'
import type { BuildPlace as Place } from '../../api/schema'
import { Load } from '../../ui'
import { Select, TextArea } from '../../ui/fields'
import { useServers } from '../servers/data'
import { canBuildFor } from '../servers/server'

type Props = {
  /** What is saved. A new app has nothing yet, and starts with the best place for this server. */
  saved?: Place
  /** The app, once it is saved with a GitHub connection. */
  appId?: string
  /** Whether it comes from a GitHub connection, so that GitHub can build it. */
  github: boolean
  teamId: string
  /** The server that runs it. */
  runsOn: string
  error: unknown
}

const HINTS: Record<Place, string> = {
  server: 'With less than 4 GB of memory, another place is the better choice.',
  build_server:
    'Another server does the work. It needs the same kind of processor as the server of the app. Its administrators can read the code, the env vars of the build and the logins for private base images.',
  github: 'GitHub limits the free build minutes of private repositories.',
}

/** Whose machines build an app. It shows nothing if there is only one place. */
export function BuildPlace({ saved, appId, github, teamId, runsOn, error }: Props) {
  const [chosen, setChosen] = useState(saved)
  const servers = useServers().data ?? []
  const fresh = saved === undefined && github
  const best = api.useQuery('get', '/git/build-place', {}, { enabled: fresh })
  const place = chosen ?? best.data?.build_on ?? 'server'
  // What is saved stays in the list, or saving something else would change it.
  const onGithub = github || saved === 'github'
  const onServer =
    saved === 'build_server' || servers.some((server) => canBuildFor(server, teamId, runsOn))
  if (!onGithub && !onServer) return null
  return (
    <div className="flex flex-col gap-3 @xl:col-span-2">
      <Select
        label="Where to build"
        name="build_on"
        value={place}
        onChange={(event) => setChosen(event.target.value as Place)}
        hint={HINTS[place]}
        error={error}
      >
        <option value="server">On Podnest’s own server</option>
        {onServer && <option value="build_server">On a build server</option>}
        {onGithub && <option value="github">On GitHub (experimental)</option>}
      </Select>
      {place === 'github' &&
        (appId ? (
          <Workflow appId={appId} />
        ) : (
          <p className="text-muted">
            GitHub needs a small file in the repository first. Create the app without deploying. Its
            settings then show the file, and adding it starts the first deploy.
          </p>
        ))}
    </div>
  )
}

/** The file that the repository needs, and the way to add it. */
function Workflow({ appId }: { appId: string }) {
  const file = api.useQuery('get', '/services/{id}/github-workflow', {
    params: { path: { id: appId } },
  })
  return (
    <Load query={file}>
      {({ path, content, add_url }) => (
        <div className="flex flex-col items-start gap-2">
          <p>
            The repository needs the file <code className="font-mono break-all">{path}</code>, on
            its main branch and on the branch that is deployed.
          </p>
          <a href={add_url} target="_blank" rel="noreferrer" className="underline">
            Add the file on GitHub
          </a>
          <details className="self-stretch">
            <summary className="cursor-pointer">Show the file</summary>
            <div className="mt-2">
              <TextArea label="Content of the file" readOnly rows={12} value={content} />
            </div>
          </details>
        </div>
      )}
    </Load>
  )
}
