import { useState } from 'react'
import { api } from '../../api/client'
import type { BuildPlace as Place } from '../../api/schema'
import { Load } from '../../ui'
import { Select, TextArea } from '../../ui/fields'

type Props = {
  /** What is saved. A new app has nothing yet, and starts with the best place for this server. */
  saved?: Place
  /** The app, once it is saved with a GitHub connection. */
  appId?: string
  error: unknown
}

/** Whose machines build an app. Only for apps from a GitHub connection. */
export function BuildPlace({ saved, appId, error }: Props) {
  const [chosen, setChosen] = useState(saved)
  const best = api.useQuery('get', '/git/build-place', {}, { enabled: saved === undefined })
  const place = chosen ?? best.data?.build_on ?? 'server'
  return (
    <div className="flex flex-col gap-3">
      <Select
        label="Where to build"
        name="build_on"
        value={place}
        onChange={(event) => setChosen(event.target.value as Place)}
        hint={
          place === 'github'
            ? 'GitHub limits the free build minutes of private repositories.'
            : 'With less than 4 GB of memory, GitHub is the better choice.'
        }
        error={error}
      >
        <option value="server">On this server</option>
        <option value="github">On GitHub (experimental)</option>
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
