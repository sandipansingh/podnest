import { Link, useNavigate, useSearch } from '@tanstack/react-router'
import { useEffect, useRef } from 'react'
import { api } from '../../api/client'
import { Load, Problem, Screen } from '../../ui'
import { backPage } from './back'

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
  <Link to="/connect" className="self-start underline">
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
    <Screen title="Connect GitHub">
      <Load query={connection}>
        {({ name, settings }) => {
          const url = settings.find((field) => field.name === 'install_url')?.value
          return (
            <>
              <p>{name} is connected. Now choose the repositories that Podnest may read.</p>
              {url?.startsWith('https://') && (
                <a
                  href={url}
                  className="self-start rounded-sm bg-button px-3 py-1.5 font-medium text-button-text"
                >
                  Choose repositories on GitHub
                </a>
              )}
              <Link to={backPage(id)} className="self-start underline">
                Do this later
              </Link>
            </>
          )
        }}
      </Load>
    </Screen>
  )
}

function GoOn() {
  const navigate = useNavigate()
  useEffect(() => {
    void navigate({ to: backPage(sessionStorage.getItem(LAST) ?? undefined), replace: true })
  }, [navigate])
  return null
}
