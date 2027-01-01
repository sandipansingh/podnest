import { useMutation, useQuery } from '@tanstack/react-query'
import { Rocket } from 'lucide-react'
import { useState } from 'react'
import { client } from '../../api/client'
import { Button, Load, Problem } from '../../ui'
import { Check } from '../../ui/fields'
import { Window } from '../../ui/Window'
import type { Place } from '../map/facts'
import { useRefresh } from './data'
import { chosen, type Plan, planOf } from './deploy-all'

/** Deploys everything in an environment, such as after an import or a copy. */
export function DeployAll({ place }: { place: Pick<Place, 'id' | 'name'> }) {
  const [open, setOpen] = useState(false)
  return (
    <>
      <Button look="go-soft" onClick={() => setOpen(true)}>
        <Rocket size={16} />
        Deploy all
      </Button>
      {open && <Ask place={place} close={() => setOpen(false)} />}
    </>
  )
}

type AskProps = { place: Pick<Place, 'id' | 'name'>; close: () => void }

/** Says first what gets a deploy, and what is left out and why. */
function Ask({ place, close }: AskProps) {
  const params = { path: { id: place.id } }
  const look = useQuery({
    queryKey: ['deploy all', place.id],
    queryFn: async () => {
      const { data } = await client.POST('/environments/{id}/deploys', {
        params: { ...params, query: { plan: true } },
        body: {},
      })
      return planOf(data)
    },
    gcTime: 0,
    // The names must not change under the button.
    refetchOnWindowFocus: false,
  })
  return (
    <Window title={`Deploy all in ${place.name}`} close={close}>
      <Load query={look}>{(plan) => <Choice place={place} plan={plan} close={close} />}</Load>
    </Window>
  )
}

function Choice({ place, plan, close }: AskProps & { plan: Plan }) {
  const [withLive, setWithLive] = useState(false)
  const refresh = useRefresh()
  const { fresh, again, notes } = plan
  const { count, only_not_live } = chosen(plan, withLive)
  const start = useMutation({
    mutationFn: async () => {
      const { data } = await client.POST('/environments/{id}/deploys', {
        params: { path: { id: place.id } },
        body: { only_not_live },
      })
      return data
    },
    onSuccess: async () => {
      close()
      await refresh()
    },
  })
  return (
    <>
      {count === 0 && <p className="text-muted">Nothing here can be deployed now.</p>}
      {fresh.length > 0 && <Names title="Not live yet" names={fresh} />}
      {fresh.length === 0 && again.length > 0 && (
        <>
          <p className="text-muted">
            Everything here is live. Each one is deployed again with its newest code.
          </p>
          <Names title="Live already" names={again} />
        </>
      )}
      {fresh.length > 0 && again.length > 0 && (
        <Check
          label={`Also deploy the ${again.length} that ${again.length === 1 ? 'is' : 'are'} live already`}
          hint={again.join(', ')}
          checked={withLive}
          onChange={(event) => setWithLive(event.target.checked)}
        />
      )}
      {notes.length > 0 && (
        <ul
          aria-label="Good to know"
          className="flex max-h-60 list-disc flex-col gap-1 overflow-y-auto pl-5 text-muted"
        >
          {notes.map((text, i) => (
            <li key={i} className="wrap-anywhere">
              {text}
            </li>
          ))}
        </ul>
      )}
      <Problem error={start.error} />
      <div className="flex flex-wrap justify-end gap-2">
        <Button look="plain" onClick={close}>
          {count === 0 ? 'Close' : 'Cancel'}
        </Button>
        {count > 0 && (
          <Button look="go" disabled={start.isPending} onClick={() => start.mutate()}>
            {`Deploy ${count} ${count === 1 ? 'app' : 'apps'}`}
          </Button>
        )}
      </div>
    </>
  )
}

/** Two apps can have the same name. */
function Names({ title, names }: { title: string; names: string[] }) {
  return (
    <section aria-label={title} className="flex flex-col gap-2">
      <h3 className="text-[13px] font-semibold text-muted">{title}</h3>
      <ul className="max-h-60 divide-y divide-line overflow-y-auto rounded-md border border-line bg-raised">
        {names.map((name, i) => (
          <li key={i} className="px-3 py-2 font-medium wrap-anywhere">
            {name}
          </li>
        ))}
      </ul>
    </section>
  )
}
