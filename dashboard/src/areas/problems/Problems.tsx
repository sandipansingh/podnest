import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, codeOf } from '../../api/client'
import type { Finding } from '../../api/schema'
import { Button, Empty, Load, Screen } from '../../ui'
import { Confirm } from '../../ui/changes'
import { useRefresh } from '../projects/data'

/** What is wrong with this install, with a fix for each. The same as `podnest doctor`. */
export default function Problems() {
  const found = api.useQuery(
    'get',
    '/system/doctor',
    {},
    {
      refetchInterval: ({ state }) => (state.data?.some((one) => one.fixing) ? 3_000 : false),
    },
  )
  if (codeOf(found.error) === 'forbidden') {
    return (
      <Screen title="Problems">
        <Empty>This is about the whole install. Only people in its first team can see it.</Empty>
      </Screen>
    )
  }
  return (
    <Screen
      title="Problems"
      actions={
        <Button look="plain" disabled={found.isFetching} onClick={() => found.refetch()}>
          Look again
        </Button>
      }
    >
      <Load query={found}>{(all) => <Findings all={all} />}</Load>
    </Screen>
  )
}

function Findings({ all }: { all: Finding[] }) {
  const wrong = all.filter((one) => !one.ok)
  const fine = all.filter((one) => one.ok)
  return (
    <>
      <section aria-labelledby="wrong" className="flex flex-col gap-3">
        <h2 id="wrong" className="font-medium">
          {wrong.length === 0
            ? 'Podnest found no problems'
            : `${wrong.length} ${wrong.length === 1 ? 'problem' : 'problems'}`}
        </h2>
        {wrong.length > 0 && (
          <ul className="divide-y divide-line rounded-md border border-line bg-panel">
            {wrong.map((one) => (
              <Wrong key={one.name} finding={one} />
            ))}
          </ul>
        )}
      </section>
      {fine.length > 0 && (
        <section aria-labelledby="fine" className="flex flex-col gap-3">
          <h2 id="fine" className="font-medium">
            What works
          </h2>
          <ul className="flex flex-col gap-1 text-muted">
            {fine.map(({ name, message }) => (
              <li key={name} className="wrap-anywhere">
                {message}
              </li>
            ))}
          </ul>
        </section>
      )}
    </>
  )
}

function Wrong({ finding }: { finding: Finding }) {
  const { name, message, fix, can_fix, fixing } = finding
  const [asking, setAsking] = useState(false)
  const can = useCan()
  const refresh = useRefresh()
  const start = api.useMutation('post', '/system/doctor/{name}/fix', {
    onSuccess: async () => {
      setAsking(false)
      await refresh()
    },
  })
  return (
    <li className="flex flex-col items-start gap-2 px-4 py-3">
      <p className="text-failed wrap-anywhere">{message}</p>
      {fix && <p className="wrap-anywhere">{fix}</p>}
      {fixing ? (
        <output className="text-building">Podnest is fixing this…</output>
      ) : (
        can_fix &&
        can('system.update') && (
          <Button look="plain" onClick={() => setAsking(true)}>
            Fix it
          </Button>
        )
      )}
      {asking && (
        <Confirm
          title="Let Podnest fix this?"
          action="Fix it"
          pending={start.isPending}
          error={start.error}
          onConfirm={() => start.mutate({ params: { path: { name } } })}
          close={() => {
            start.reset()
            setAsking(false)
          }}
        >
          <p className="wrap-anywhere">{message}</p>
          <p className="wrap-anywhere">{fix}</p>
        </Confirm>
      )}
    </li>
  )
}
