import { useQuery } from '@tanstack/react-query'
import { useState } from 'react'
import { createPortal } from 'react-dom'
import { api, client, codeOf } from '../../api/client'
import { Load, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { warningsOf } from '../copies/plan'
import type { Place } from '../map/facts'
import { useRefresh } from './data'
import { moreLook } from './More'

type Props = { place: Pick<Place, 'id' | 'name'> }

/** Stops or starts everything in an environment. Two entries of a menu. */
export function PowerAll({ place }: Props) {
  const [asking, setAsking] = useState<'stop' | 'start'>()
  return (
    <>
      <button type="button" className={`${moreLook} text-left`} onClick={() => setAsking('stop')}>
        Stop all
      </button>
      <button type="button" className={`${moreLook} text-left`} onClick={() => setAsking('start')}>
        Start all
      </button>
      {/* Not inside the menu, which closes now. */}
      {asking &&
        createPortal(
          <Ask way={asking} place={place} close={() => setAsking(undefined)} />,
          document.body,
        )}
    </>
  )
}

const WAYS = {
  stop: {
    path: '/environments/{id}/stop',
    title: 'Stop all in',
    action: 'Stop all',
    done: 'Everything was stopped.',
    about:
      'Visitors see that these are stopped, until someone starts them. Databases go on, and no data is lost.',
  },
  start: {
    path: '/environments/{id}/start',
    title: 'Start all in',
    action: 'Start all',
    done: 'Everything was started.',
    about: 'These start again with the version they had.',
  },
} as const

/** Says first which ones, in the words of the server. */
function Ask({ way, place, close }: Props & { way: 'stop' | 'start'; close: () => void }) {
  const { path, title, action, done, about } = WAYS[way]
  const params = { path: { id: place.id } }
  const refresh = useRefresh()
  const look = useQuery({
    queryKey: [way, 'all', place.id],
    queryFn: async () =>
      (await client.POST(path, { params: { ...params, query: { plan: true } } })).data,
    gcTime: 0,
    retry: false,
    refetchOnWindowFocus: false,
  })
  const change = api.useMutation('post', path, {
    onSuccess: async (answer) => {
      offerUndo(done, answer)
      close()
      await refresh()
    },
  })
  // Nothing runs, or nothing was stopped: to ask again cannot help.
  const none = codeOf(look.error) === 'conflict'
  return (
    <Confirm
      look={way === 'stop' ? 'warn' : 'go'}
      title={`${title} ${place.name}?`}
      action={action}
      pending={change.isPending || !look.isSuccess}
      error={change.error}
      onConfirm={() => change.mutate({ params })}
      close={close}
    >
      {none ? (
        <Problem error={look.error} />
      ) : (
        <Load query={look}>
          {(answer) => (
            <>
              <p>{about}</p>
              <ul className="max-h-60 list-disc overflow-y-auto pl-5">
                {namesOf(answer).map((name, i) => (
                  <li key={i} className="wrap-anywhere">
                    {name}
                  </li>
                ))}
              </ul>
              {warningsOf(answer).map((text, i) => (
                <p key={i} className="text-muted wrap-anywhere">
                  {text}
                </p>
              ))}
            </>
          )}
        </Load>
      )}
    </Confirm>
  )
}

const namesOf = (answer: unknown): string[] =>
  (answer as { change?: { after?: { apps?: string[] } } } | undefined)?.change?.after?.apps ?? []
