import { Link, useNavigate } from '@tanstack/react-router'
import { useEffect, useRef, useState } from 'react'
import { api } from '../../api/client'
import { Button, Empty, Field, Load, Problem, Screen } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { Check, focus, Select, TextArea } from '../../ui/fields'
import { useRefresh, useTeamsForNew } from '../projects/data'
import { Trail } from '../projects/tabs'
import { useServers } from '../servers/data'
import { countInWords, previewOf, readForm, type Source, startedOf, type Wish } from './found'
import { Items } from './Items'

const NAMES: Record<Source, string> = { coolify: 'Coolify', dokploy: 'Dokploy' }

/** Asks the route of the source. `gcTime` forgets the token as soon as this page is closed. */
function useImport() {
  const coolify = api.useMutation('post', '/imports/coolify', { gcTime: 0 })
  const dokploy = api.useMutation('post', '/imports/dokploy', { gcTime: 0 })
  const run = (wish: Wish, plan: boolean, signal?: AbortSignal): Promise<unknown> => {
    const rest = { params: { query: { plan } }, signal }
    return wish.source === 'coolify'
      ? coolify.mutateAsync({ body: wish.body, ...rest })
      : dokploy.mutateAsync({ body: wish.body, ...rest })
  }
  return run
}

export default function Import() {
  const me = api.useQuery('get', '/me')
  const teams = useTeamsForNew()
  return (
    <div>
      <Trail steps={[{ to: '/projects', title: 'Projects' }]} />
      <Screen title="Import">
        <Load query={me}>
          {() =>
            teams.length === 0 ? (
              <Empty>You may not create projects, so you cannot import any.</Empty>
            ) : (
              <Steps teams={teams} />
            )
          }
        </Load>
      </Screen>
    </div>
  )
}

type Teams = { id: string; name: string }[]
type Shown = { wish: Wish; answer: unknown }

function Steps({ teams }: { teams: Teams }) {
  const [source, setSource] = useState<Source>('coolify')
  const [shown, setShown] = useState<Shown>()
  const [error, setError] = useState<unknown>()
  const [reading, setReading] = useState<AbortController>()
  const run = useImport()

  // Leaving the page stops the reading, or the team could not start another one.
  const running = useRef<AbortController>(undefined)
  useEffect(() => () => running.current?.abort(), [])

  async function read(form: FormData) {
    if (running.current) return
    const stop = new AbortController()
    running.current = stop
    setError(undefined)
    setReading(stop)
    try {
      const wish = await readForm(source, form, teams[0]!.id)
      const answer = await run(wish, true, stop.signal)
      if (!stop.signal.aborted) setShown({ wish, answer })
    } catch (problem) {
      if (!stop.signal.aborted) setError(problem)
    } finally {
      running.current = undefined
      setReading(undefined)
    }
  }

  return (
    <>
      {shown && <Preview {...shown} back={() => setShown(undefined)} />}
      {/* It stays, so that nobody has to type the token again after going back. */}
      <form
        hidden={shown !== undefined}
        className={shown ? undefined : 'flex max-w-md flex-col gap-4'}
        onSubmit={(event) => {
          event.preventDefault()
          void read(new FormData(event.currentTarget))
        }}
      >
        <p className="text-muted">
          Do you have a file from another Podnest?{' '}
          <Link to="/import/podnest" className="text-text underline">
            Import it here
          </Link>
          .
        </p>
        <p className="text-muted">
          Bring your projects over from another platform. You first see what comes over. Nothing
          changes on the old side, and nothing is deployed.
        </p>
        <fieldset disabled={reading !== undefined} className="flex flex-col gap-4">
          <div role="radiogroup" aria-label="Where from" className="flex gap-6">
            {(['coolify', 'dokploy'] as const).map((one) => (
              <Check
                key={one}
                type="radio"
                name="source"
                label={NAMES[one]}
                checked={source === one}
                onChange={() => {
                  setSource(one)
                  setError(undefined)
                }}
              />
            ))}
          </div>
          {source === 'coolify' ? <Coolify error={error} /> : <Dokploy error={error} />}
          <Place teams={teams} error={error} />
        </fieldset>
        <Problem
          error={error}
          fields={['url', 'token', 'projects', 'export', 'passphrase', 'server_id', 'team_id']}
        />
        {reading && (
          <output>
            {source === 'coolify'
              ? 'Reading Coolify. A large install can take up to 3 minutes.'
              : 'Reading the file.'}
          </output>
        )}
        <div className="flex gap-2">
          <Button type="submit" disabled={reading !== undefined}>
            Show what comes over
          </Button>
          {reading && (
            <Button look="plain" onClick={() => reading.abort()}>
              Stop
            </Button>
          )}
        </div>
      </form>
    </>
  )
}

function Coolify({ error }: { error: unknown }) {
  const [url, setUrl] = useState('')
  const open = url.trim().toLowerCase().startsWith('http://')
  return (
    <>
      <Field
        label="Address of Coolify"
        name="url"
        type="url"
        required
        autoComplete="off"
        placeholder="https://coolify.example.com"
        value={url}
        onChange={(event) => setUrl(event.target.value)}
        error={error}
        hint={open ? 'Without https:// others on the way can read the token.' : undefined}
      />
      <Field
        label="API token"
        name="token"
        type="password"
        required
        autoComplete="off"
        error={error}
        hint="In Coolify, switch on the API under Settings. Then make a token under Keys & Tokens as an owner or admin, with the permission read:sensitive. Podnest uses it once and does not save it."
      />
      <TextArea
        label="Only these projects"
        name="projects"
        rows={3}
        error={error}
        hint="One name in each line. Empty means all."
      />
    </>
  )
}

function Dokploy({ error }: { error: unknown }) {
  return (
    <>
      <Field
        label="Export file"
        name="export"
        type="file"
        required
        error={error}
        hint="In Dokploy, export a project. The file ends in .dokploy and holds one project."
      />
      <Field
        label="Passphrase"
        name="passphrase"
        type="password"
        required
        autoComplete="off"
        error={error}
        hint="The one you chose for the export. Podnest does not save it."
      />
    </>
  )
}

function Place({ teams, error }: { teams: Teams; error: unknown }) {
  const servers = useServers().data ?? []
  return (
    <>
      {teams.length > 1 && (
        <Select label="Team" name="team_id" error={error}>
          {teams.map((team) => (
            <option key={team.id} value={team.id}>
              {team.name}
            </option>
          ))}
        </Select>
      )}
      {servers.length > 1 && (
        <Select label="Server" name="server_id" error={error} hint="Where the apps will run.">
          {servers.map((server) => (
            <option key={server.id} value={server.id}>
              {server.name}
            </option>
          ))}
        </Select>
      )}
    </>
  )
}

function Preview({ wish, answer, back }: Shown & { back: () => void }) {
  const navigate = useNavigate()
  const refresh = useRefresh()
  const run = useImport()
  const [error, setError] = useState<unknown>()
  const [waits, setWaits] = useState<string>()
  const [pending, setPending] = useState(false)
  // A double click comes before the button is disabled.
  const started = useRef(false)
  const preview = previewOf(answer)
  const from = NAMES[wish.source]

  async function start() {
    if (started.current) return
    started.current = true
    setError(undefined)
    setPending(true)
    try {
      const done = await run(wish, false)
      const { id, planId } = startedOf(done)
      if (id) {
        offerUndo(`The import from ${from} is done.`, done)
        await navigate({ to: `/import/${id}` })
        void refresh()
      } else {
        setWaits(planId ?? '')
      }
    } catch (problem) {
      started.current = false
      setError(problem)
    } finally {
      setPending(false)
    }
  }

  if (!preview) return <Problem error={new Error('Podnest does not understand this answer.')} />
  if (waits !== undefined) {
    return (
      <p>
        Nothing was created yet. Somebody who may approve it has to look at it first.{' '}
        <Link to={waits ? `/approvals/${waits}` : '/approvals'} className="underline">
          Open the approval
        </Link>
      </p>
    )
  }
  const count = countInWords(preview.items)
  return (
    <>
      <p ref={focus} tabIndex={-1}>
        {count ? `This creates ${count} from ${from}.` : `Nothing can come over from ${from}.`}{' '}
        Nothing was created yet.
      </p>
      <Items {...preview} />
      <Problem error={error} />
      {pending && <output>Importing. Keep this page open.</output>}
      <div className="flex gap-2">
        <Button disabled={pending || !count} onClick={() => void start()}>
          Import
        </Button>
        <Button look="plain" disabled={pending} onClick={back}>
          Back
        </Button>
      </div>
    </>
  )
}
