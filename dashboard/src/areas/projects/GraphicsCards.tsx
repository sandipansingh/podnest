import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { Project, Service } from '../../api/schema'
import { Button, Field, Load, Panel, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { offerUndo } from '../../ui/changes'
import { inSentence } from '../servers/move'
import { useRefresh } from './data'
import { MOST, withLinks } from './gpus'
import { Time } from './parts'

/** How many cards an app gets, and what its server has. Experimental. */
export function GraphicsCards({ app, project }: { app: Service; project: Project }) {
  const can = useCan()
  const gpus = api.useQuery('get', '/services/{id}/gpus', { params: { path: { id: app.id } } })
  const mayEdit = can('services.update', { ...app, team_id: project.team_id })
  return (
    <Section
      title="Graphics cards"
      about="Experimental: this was not tried with a real card yet. Only for cards of NVIDIA."
    >
      <Panel>
        <Load query={gpus}>
          {({ count, cards }) => (
            <div className="flex flex-col gap-6">
              <Wanted key={count} app={app} count={count} mayEdit={mayEdit} />
              {cards.length > 0 && (
                <div>
                  <h3 className="font-medium">Cards of this app</h3>
                  <ul className="text-muted">
                    {cards.map(({ bus, name }) => (
                      <li key={bus}>{name}</li>
                    ))}
                  </ul>
                </div>
              )}
              <OfServer id={app.server_id} />
            </div>
          )}
        </Load>
      </Panel>
    </Section>
  )
}

function Wanted({ app, count, mayEdit }: { app: Service; count: number; mayEdit: boolean }) {
  const refresh = useRefresh()
  const save = api.useMutation('put', '/services/{id}/gpus', {
    onSuccess: async (answer) => {
      offerUndo('Saved. The next deploy uses it.', answer)
      await refresh()
    },
  })
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault()
        const wanted = Number(new FormData(event.currentTarget).get('count'))
        if (wanted === count) return
        save.mutate({ params: { path: { id: app.id } }, body: { count: wanted } })
      }}
    >
      <fieldset disabled={!mayEdit} className="flex max-w-lg flex-col gap-5">
        <Field
          label="How many the app needs"
          name="count"
          type="number"
          required
          min={0}
          max={MOST}
          defaultValue={count}
          hint="0 means none. Apps can get the same card, and then share its memory."
          error={save.error}
        />
        <Problem error={save.error} fields={['count']} />
        {mayEdit && (
          <Button look="plain" type="submit" className="self-start" disabled={save.isPending}>
            Save graphics cards
          </Button>
        )}
      </fieldset>
    </form>
  )
}

/** The engine needs up to two minutes if a card hangs. */
const LONGEST = 150_000

/** Only for those who may see the server. */
function OfServer({ id }: { id: string }) {
  const can = useCan()
  const params = { path: { id } }
  const server = api.useQuery('get', '/servers/{id}', { params }, { retry: false })
  // What was known when somebody asked to look, until something newer is there.
  const [asked, setAsked] = useState<{ before: number | null | undefined; at: number }>()
  const [late, setLate] = useState(false)
  const gpus = api.useQuery(
    'get',
    '/servers/{id}/gpus',
    { params },
    {
      enabled: server.data !== undefined,
      refetchInterval: ({ state }) => {
        if (!asked || state.data?.looked_at !== asked.before) return false
        return Date.now() - asked.at < LONGEST ? 2_000 : false
      },
    },
  )
  const look = api.useMutation('post', '/servers/{id}/gpus/look', {
    onSuccess: () => {
      setLate(false)
      setAsked({ before: gpus.data?.looked_at, at: Date.now() })
      setTimeout(() => setLate(true), LONGEST)
      void gpus.refetch()
    },
  })
  if (!server.data) return null
  const mayLook = can(
    'servers.update',
    server.data.team_id ? { team_id: server.data.team_id } : undefined,
  )
  const waiting = asked !== undefined && gpus.data?.looked_at === asked.before
  return (
    <div className="border-t border-line pt-6">
      <Load query={gpus}>
        {({ looked_at, driver, problem, cards }) => (
          <div className="flex flex-col gap-4">
            <div className="flex flex-wrap items-start justify-between gap-4">
              <div>
                <h3 className="font-medium">Cards of {inSentence(server.data.name)}</h3>
                <output className="block text-muted">
                  {waiting && late ? (
                    'There is no answer yet. Please look again.'
                  ) : waiting ? (
                    'Looking…'
                  ) : looked_at ? (
                    <>
                      Podnest looked <Time at={looked_at} />.
                    </>
                  ) : (
                    'Podnest did not look for cards yet.'
                  )}
                </output>
              </div>
              {mayLook && (
                <Button
                  look="plain"
                  disabled={look.isPending || (waiting && !late)}
                  onClick={() => look.mutate({ params })}
                >
                  {looked_at ? 'Look again' : 'Look for cards'}
                </Button>
              )}
            </div>
            <Problem error={look.error} />
            {problem && <Missing text={problem} />}
            {cards.length > 0 && (
              <ul className="divide-y divide-line rounded-md border border-line">
                {cards.map(({ bus, name, apps }) => (
                  <li key={bus} className="flex flex-wrap justify-between gap-x-4 px-4 py-3">
                    <span className="font-medium wrap-anywhere">{name}</span>
                    <span className="text-muted wrap-anywhere">
                      {apps.map((user) => user.name).join(', ') || 'Not used'}
                    </span>
                  </li>
                ))}
              </ul>
            )}
            {driver && <p className="text-muted">Driver {driver}</p>}
          </div>
        )}
      </Load>
    </div>
  )
}

function Missing({ text }: { text: string }) {
  return (
    <p className="rounded-md border border-building/30 bg-building-bg px-4 py-3 wrap-anywhere">
      {withLinks(text).map((part) =>
        part.href ? (
          <a
            key={part.text}
            href={part.href}
            target="_blank"
            rel="noreferrer"
            className="underline"
          >
            NVIDIA’s guide
          </a>
        ) : (
          part.text
        ),
      )}
    </p>
  )
}
