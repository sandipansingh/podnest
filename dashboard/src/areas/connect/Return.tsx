import { Link, useNavigate, useSearch } from '@tanstack/react-router'
import { Check } from 'lucide-react'
import { useEffect, useRef } from 'react'
import { api } from '../../api/client'
import { buttonLook, Load, Problem, Screen } from '../../ui'
import { backPage } from './back'
import { Way } from './Way'

const LAST = 'connect.last'

type Search = { code?: string; state?: string; installation_id?: unknown; connection?: string }

/** GitHub sends the browser here twice: after the app was made, and after repositories were chosen. */
export default function Return() {
  const search: Search = useSearch({ strict: false })
  if (search.code && search.state) return <Finish code={search.code} state={search.state} />
  if (search.connection) return <Choose id={search.connection} />
  if (search.installation_id !== undefined) return <GoOn />
  return (
    <Screen title="Connect GitHub">
      <p>There is nothing to finish here.</p>
      <Again />
    </Screen>
  )
}

const Again = () => (
  <Link to="/connect" className={`${buttonLook('plain')} self-start`}>
    Start again
  </Link>
)

function Finish({ code, state }: { code: string; state: string }) {
  const navigate = useNavigate()
  const { mutate, error } = api.useMutation('post', '/git/github/finish', {
    onSuccess: async (made) => {
      if (!('id' in made)) return
      sessionStorage.setItem(LAST, made.id)
      // The code works only once, so it may not stay in the address.
      await navigate({ to: '/connect/github', search: { connection: made.id }, replace: true })
    },
  })
  const sent = useRef(false)
  useEffect(() => {
    if (sent.current) return
    sent.current = true
    mutate({ body: { code: String(code), state: String(state) } })
  }, [mutate, code, state])
  return (
    <Screen title="Connect GitHub">
      {error ? (
        <>
          <Problem error={error} />
          <Again />
        </>
      ) : (
        <p className="text-muted">Finishing…</p>
      )}
    </Screen>
  )
}

function Choose({ id }: { id: string }) {
  const connection = api.useQuery('get', '/connections/{id}', { params: { path: { id } } })
  return (
    <Load query={connection}>
      {({ name, settings }) => {
        const url = settings.find((field) => field.name === 'install_url')?.value
        return (
          <Way
            make={
              <p className="flex items-center gap-2 text-muted">
                <Check size={16} className="text-live" />
                {name} is connected.
              </p>
            }
            choose={
              <>
                <p className="text-muted">
                  You say which ones Podnest may read. New pushes can deploy by themselves.
                </p>
                <div className="flex flex-wrap items-center gap-2 pt-2">
                  {url?.startsWith('https://') && (
                    <a href={url} className={buttonLook('main')}>
                      Choose repositories on GitHub
                    </a>
                  )}
                  <Link to={backPage(id)} className={buttonLook('quiet')}>
                    Do this later
                  </Link>
                </div>
              </>
            }
          />
        )
      }}
    </Load>
  )
}

function GoOn() {
  const navigate = useNavigate()
  useEffect(() => {
    void navigate({ to: backPage(sessionStorage.getItem(LAST) ?? undefined), replace: true })
  }, [navigate])
  return null
}
