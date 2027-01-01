import { EyeOff, FileCode, KeyRound, type LucideIcon, SearchCheck } from 'lucide-react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type {
  Project,
  PublicSecrets as Secrets,
  PublicSecretsSearch as Search,
  Service,
} from '../../api/schema'
import { Button, Load, Problem } from '../../ui'
import { offerUndo } from '../../ui/changes'
import { Status } from '../../ui/Status'
import { useAskFirst } from '../projects/AskFirst'
import { useRefresh } from '../projects/data'
import { When } from '../teams/parts'

type Props = { app: Service; project: Project }

/** Warns when visitors of an app can read one of its secrets. */
export default function PublicSecrets({ app, project }: Props) {
  const query = api.useQuery(
    'get',
    '/services/{id}/public-secrets',
    { params: { path: { id: app.id } } },
    // The search comes within a minute or so.
    { refetchInterval: ({ state }) => (state.data?.on && !state.data.search ? 10_000 : false) },
  )
  return (
    <Load query={query}>
      {(secrets) => (
        <div className="grid grid-cols-1 items-start gap-6 lg:grid-cols-2">
          <div className="flex min-w-0 flex-col gap-6">
            <Switch app={app} project={project} secrets={secrets} />
            {secrets.on && !secrets.cannot && <Found app={app} search={secrets.search} />}
          </div>
          <Facts />
        </div>
      )}
    </Load>
  )
}

function Switch({ app, project, secrets }: Props & { secrets: Secrets }) {
  const refresh = useRefresh()
  const mayChange = useCan()('services.update', {
    team_id: project.team_id,
    project_id: app.project_id,
    environment_id: app.environment_id,
  })
  const { ask, pending, error, question } = useAskFirst({
    title: `Search the pages of ${app.name}?`,
    action: 'Switch on',
    send: async (on: boolean, plan) => {
      const params = { path: { id: app.id }, query: { plan } }
      return (await client.PUT('/services/{id}/public-secrets', { params, body: { on } })).data
    },
    done: async (answer) => {
      const now = secrets.on ? 'off' : 'on'
      offerUndo(`The search for secrets in ${app.name} was switched ${now}.`, answer)
      await refresh()
    },
  })
  return (
    <section
      aria-labelledby="public-secrets-title"
      className="flex flex-col items-start gap-4 rounded-lg border border-line bg-raised p-5 shadow-card"
    >
      <div className="flex w-full flex-wrap items-center justify-between gap-2">
        <h2 id="public-secrets-title" className="text-base font-semibold">
          Warn when visitors can read a secret
        </h2>
        <State secrets={secrets} />
      </div>
      <p className="text-muted">
        After each deploy, Podnest opens the app's first page and the scripts and styles that it
        loads. If the value of a secret env var is in there, it tells the team.
      </p>
      {secrets.cannot && <p>{secrets.cannot}</p>}
      {mayChange && (secrets.on || !secrets.cannot) && (
        <Button
          look={secrets.on ? 'warn-soft' : 'go'}
          disabled={pending}
          onClick={() => ask(!secrets.on)}
        >
          Switch {secrets.on ? 'off' : 'on'}
        </Button>
      )}
      <Problem error={error} />
      {question}
    </section>
  )
}

function State({ secrets: { on, cannot, search } }: { secrets: Secrets }) {
  if (!on) return <Status look="asleep">Off</Status>
  if (cannot) return <Status look="asleep">Does nothing</Status>
  if (!search) return <Status look="building">Waits for its turn</Status>
  if (search.failed) return <Status look="asleep">Not searched</Status>
  return search.found ? (
    <Status look="failed">Secret found</Status>
  ) : (
    <Status look="live">Nothing found</Status>
  )
}

/** Names that build tools put into pages on purpose. */
const MEANT_FOR_PAGES =
  /^(NEXT_PUBLIC_|VITE_|PUBLIC_|NUXT_PUBLIC_|REACT_APP_|GATSBY_|EXPO_PUBLIC_|VUE_APP_)/

function Found({ app, search }: { app: Service; search?: Search | null }) {
  return (
    <section
      aria-labelledby="found-title"
      className="flex min-w-0 flex-col gap-3 rounded-lg border border-line bg-panel px-5 py-4"
    >
      <h2 id="found-title" className="font-medium">
        The version that is live now
      </h2>
      <Result app={app} search={search} />
    </section>
  )
}

function Result({ app, search }: { app: Service; search?: Search | null }) {
  if (!search) {
    return <p className="text-muted">It was not searched yet. This takes a minute or two.</p>
  }
  if (search.failed) {
    return (
      <p>
        Podnest asked {app.name} for its first page several times and got none, so nobody knows. It
        tries again after the next deploy.
      </p>
    )
  }
  const meant = search.leaks?.find(({ env_var }) => MEANT_FOR_PAGES.test(env_var))
  return (
    <>
      <p className="text-muted">
        {search.files === 1 ? '1 file was' : `${search.files} files were`} searched,{' '}
        <When at={search.at} />.
        {search.left_out > 0 &&
          ` ${search.left_out} more could not be read in full, or not at all.`}
      </p>
      {search.env_vars_left_out > 0 && (
        <p>
          This app has very many secrets. Podnest did not search for {search.env_vars_left_out} of
          them.
        </p>
      )}
      {!search.found && <p>None of the app's secrets is in them.</p>}
      {search.found && !search.leaks && (
        <p>Visitors can read a secret of this app. Ask somebody who may see its env vars.</p>
      )}
      {search.leaks && search.leaks.length > 0 && (
        <>
          <ul className="divide-y divide-line">
            {search.leaks.map(({ env_var, path }) => (
              <li key={`${env_var} ${path}`} className="py-2">
                <code className="break-all font-medium">{env_var}</code> is in{' '}
                <code className="break-all">{path}</code>
              </li>
            ))}
          </ul>
          <p>
            Get a new secret from whoever gave it to you, because people may have copied this one.
            Then use it only in code that runs on the server, and deploy again.
          </p>
        </>
      )}
      {meant && (
        <p>
          Build tools put each env var with a name like <code>{meant.env_var}</code> into the page
          on purpose. If everybody may read it, mark it as not secret.
        </p>
      )}
    </>
  )
}

const facts: [LucideIcon, string, string][] = [
  [
    EyeOff,
    'The secret is never repeated',
    'Podnest saves and sends only the name of the env var and the file. Not the value, and no part of it.',
  ],
  [
    SearchCheck,
    'What it finds',
    'The value as it is, as text in JSON or HTML, and in base64. Only env vars marked secret, with 12 characters or more, that no other env var shows.',
  ],
  [
    FileCode,
    'Where it looks',
    'In the page at / and up to 49 scripts and styles that it loads from the same address. Not in other pages, in scripts that load later, or behind a login of the app.',
  ],
  [
    KeyRound,
    'It only warns',
    'A deploy never waits for it and never fails because of it. "Nothing found" is no proof that the app is safe.',
  ],
]

function Facts() {
  return (
    <section
      aria-label="Good to know"
      className="divide-y divide-line rounded-lg border border-line bg-panel"
    >
      {facts.map(([Icon, title, text]) => (
        <div key={title} className="flex gap-3 px-5 py-4">
          <Icon size={16} aria-hidden="true" className="mt-0.5 shrink-0 text-muted" />
          <div>
            <h3 className="font-medium">{title}</h3>
            <p className="text-muted">{text}</p>
          </div>
        </div>
      ))}
    </section>
  )
}
