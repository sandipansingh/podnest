import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { api, codeOf } from '../../api/client'
import type { AiApp } from '../../api/schema'
import { Button, Empty, Load, Panel, Problem, Screen } from '../../ui'
import { Select } from '../../ui/fields'
import { expiryOf } from '../api-keys/expiry'
import { useProjects } from '../projects/data'
import { PermissionPicker } from '../teams/PermissionPicker'
import { type Ask, askIn } from './ask'

export default function ConnectAi() {
  const [ask] = useState(() => askIn(window.location.search))
  return (
    <Screen
      title="Connect an AI app"
      about="An AI app wants to work with your Podnest. It never gets more rights than you have."
    >
      {ask ? <Question ask={ask} /> : <Empty>Start in the AI app, not here.</Empty>}
    </Screen>
  )
}

function Question({ ask }: { ask: Ask }) {
  const app = api.useQuery('get', '/mcp/sign-in', { params: { query: ask } })
  const me = api.useQuery('get', '/me')
  if (codeOf(app.error) === 'not_found') {
    return (
      <Empty>
        AI apps that run elsewhere cannot sign in here. An Owner of the first team can switch it on
        under{' '}
        <Link to="/ai-tools" className="underline">
          AI tools
        </Link>
        .
      </Empty>
    )
  }
  return (
    <Load query={app}>
      {(found) => (
        <Load query={me}>{({ teams }) => <Choose ask={ask} app={found} teams={teams} />}</Load>
      )}
    </Load>
  )
}

type ChooseProps = { ask: Ask; app: AiApp; teams: { id: string; name: string }[] }

function Choose({ ask, app, teams }: ChooseProps) {
  const projects = useProjects()
  const [team_id, setTeam] = useState(teams[0]?.id ?? '')
  const [project_id, setProject] = useState('')
  const [permissions, setPermissions] = useState<string[]>([])
  const letIn = api.useMutation('post', '/mcp/sign-in', {
    // `gcTime` forgets the code when this page is closed.
    gcTime: 0,
    onSuccess: (answer) => {
      if ('redirect_to' in answer) window.location.assign(String(answer.redirect_to))
    },
  })
  const { error } = letIn
  // A plan waits only for a key, and this page is for people. It says so all the same.
  const waits = letIn.data && !('redirect_to' in letIn.data)
  return (
    <Panel>
      <form
        className="flex max-w-3xl flex-col gap-5"
        onSubmit={(event) => {
          event.preventDefault()
          const form = new FormData(event.currentTarget)
          letIn.mutate({
            body: {
              ...ask,
              team_id,
              project_id: project_id || null,
              permissions,
              expires_at: expiryOf(String(form.get('expires_at')), Date.now()),
            },
          })
        }}
      >
        <div className="flex flex-col gap-2">
          <p>The access goes to</p>
          {/* First and alone, because the app chooses its name freely. */}
          <p className="text-lg font-medium wrap-anywhere">{app.sends_to}</p>
          <p className="text-muted wrap-anywhere">
            The app calls itself “<bdi>{app.name}</bdi>”. Podnest cannot check that name.
          </p>
          <p className="text-muted">
            {app.on_this_computer
              ? 'That is a program on your own computer. Go on only if you started this there yourself just now.'
              : 'Go on only if you know this website and started this there yourself just now.'}
          </p>
        </div>
        {teams.length > 1 && (
          <Select
            label="Team"
            name="team_id"
            value={team_id}
            error={error}
            onChange={(event) => {
              setTeam(event.target.value)
              setProject('')
            }}
          >
            {teams.map(({ id, name }) => (
              <option key={id} value={id}>
                {name}
              </option>
            ))}
          </Select>
        )}
        <Problem error={projects.error} />
        <Select
          label="Where"
          name="project_id"
          value={project_id}
          error={error}
          onChange={(event) => setProject(event.target.value)}
        >
          <option value="">All projects you can see</option>
          {projects.data
            ?.filter((project) => project.team_id === team_id)
            .map(({ id, name }) => (
              <option key={id} value={id}>
                Only {name}
              </option>
            ))}
        </Select>
        <Select label="Works for" name="expires_at" defaultValue="90" error={error}>
          <option value="30">30 days</option>
          <option value="90">90 days</option>
          <option value="365">1 year</option>
          <option value="never">Until you delete its key</option>
        </Select>
        <PermissionPicker
          value={permissions}
          onChange={setPermissions}
          place={{ team_id, project_id }}
          error={error}
        />
        <p className="text-muted">
          What it reads goes to the company behind it. Risky changes wait until you approve them. It
          gets a key under{' '}
          <Link to="/api-keys" className="underline">
            API keys
          </Link>
          . Delete that key to end the access.
        </p>
        <Problem error={error} fields={['team_id', 'project_id', 'expires_at', 'permissions']} />
        {waits && <p role="alert">This has to be approved first. Start again after that.</p>}
        <div className="flex flex-wrap gap-2">
          <Button type="submit" disabled={letIn.isPending || letIn.isSuccess}>
            Let it in
          </Button>
          <Button look="plain" onClick={() => window.location.assign(app.refuse_url)}>
            Refuse
          </Button>
        </div>
      </form>
    </Panel>
  )
}
