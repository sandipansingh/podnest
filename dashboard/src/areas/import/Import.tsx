import { Link, useNavigate, useSearch } from '@tanstack/react-router'
import { useEffect, useRef, useState } from 'react'
import { api } from '../../api/client'
import { Button, Field, Panel, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { focus, Select, TextArea } from '../../ui/fields'
import { BarActions } from '../../ui/Trail'
import { useRefresh } from '../projects/data'
import { useServers } from '../servers/data'
import { countInWords, previewOf, readForm, type Source, startedOf, type Wish } from './found'
import { Beside, Frame, LAST_STEPS, type Teams } from './Frame'
import { Items, Refused } from './Items'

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
  const search = useSearch({ strict: false }) as { from?: string }
  const source: Source = search.from === 'dokploy' ? 'dokploy' : 'coolify'
  return (
    <Frame from={source}>
      {/* Another platform starts the page again, which also stops the reading. */}
      {(teams) => <Reading key={source} source={source} teams={teams} />}
    </Frame>
  )
}

const STEPS: Record<Source, { title: string; about: string }[]> = {
  coolify: [
    {
      title: 'Switch on the API',
      about: 'In Coolify, it is under Settings.',
    },
    {
      title: 'Make a token',
      about:
        'Under Keys & Tokens, as an owner or admin, with the permission read:sensitive. You can delete it after the import.',
    },
    ...LAST_STEPS,
  ],
  dokploy: [
    {
      title: 'Export a project',
      about: 'In Dokploy. The file ends in .dokploy and holds one project.',
    },
    ...LAST_STEPS,
  ],
}

type Shown = { wish: Wish; answer: unknown }

function Reading({ source, teams }: { source: Source; teams: Teams }) {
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
      <div hidden={shown !== undefined}>
        <Beside steps={STEPS[source]}>
          <form
            aria-label={`Import from ${NAMES[source]}`}
            className="flex flex-col gap-4"
            onSubmit={(event) => {
              event.preventDefault()
              void read(new FormData(event.currentTarget))
            }}
          >
            <fieldset disabled={reading !== undefined} className="flex min-w-0 flex-col gap-4">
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
                <Button look="warn-soft" onClick={() => reading.abort()}>
                  Stop
                </Button>
              )}
            </div>
          </form>
        </Beside>
      </div>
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
        hint="Podnest uses it once and does not save it."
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
      <Field label="Export file" name="export" type="file" required error={error} />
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
      <Panel>
        <p className="font-medium">It waits for an approval</p>
        <p className="text-muted">
          Nothing was created yet. Somebody who may approve it has to look at it first.{' '}
          <Link to={waits ? `/approvals/${waits}` : '/approvals'} className="text-text underline">
            Open the approval
          </Link>
        </p>
      </Panel>
    )
  }
  const count = countInWords(preview.items)
  return (
    <>
      <BarActions>
        <Button look="plain" disabled={pending} onClick={back}>
          Back
        </Button>
        <Button disabled={pending || !count} onClick={() => void start()}>
          Import
        </Button>
      </BarActions>
      <Panel>
        <p ref={focus} tabIndex={-1} className="font-medium outline-none">
          {count ? `This creates ${count} from ${from}.` : `Nothing can come over from ${from}.`}
        </p>
        <p className="text-muted">Nothing was created yet.</p>
        {pending && <output>Importing. Keep this page open.</output>}
      </Panel>
      <Refused error={error} />
      <Items {...preview} />
      {/* Again, because the list can be long. */}
      {count && (
        <Button className="self-start" disabled={pending} onClick={() => void start()}>
          Import
        </Button>
      )}
    </>
  )
}
