import { useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import type { Rules, ServerRoom } from '../../api/schema'
import { Button, Field, Load, Problem } from '../../ui'
import { Section } from '../../ui/Card'
import { offerUndo } from '../../ui/changes'
import { Status } from '../../ui/Status'
import { List, Row } from '../../ui/Table'
import { useAskFirst } from '../projects/AskFirst'
import { Time } from '../projects/parts'
import { isForbidden, OnlyFirstTeam, Page } from '../settings/Page'
import { lastDid, numberIn } from './words'

/** How many earlier versions stay on the servers, and making room when a disk fills up. */
export default function Disk() {
  const query = api.useQuery(
    'get',
    '/make-room',
    {},
    {
      refetchInterval: ({ state }) =>
        state.data?.servers.some((server) => server.working) ? 3_000 : false,
    },
  )
  return (
    <Page>
      {isForbidden(query.error) ? (
        <OnlyFirstTeam />
      ) : (
        <Load query={query}>
          {({ rules, servers }) => (
            <div className="flex flex-col gap-8 pb-20">
              {/* A new number from the server, for example after an undo, starts its form again. */}
              <Versions key={`kept-${rules.kept}`} rules={rules} />
              <FullDisk key={`percent-${rules.percent}`} rules={rules} />
              <Servers servers={servers} />
            </div>
          )}
        </Load>
      )}
    </Page>
  )
}

function useSave() {
  const queries = useQueryClient()
  return useAskFirst<Rules>({
    title: 'Save this for all servers?',
    action: 'Save',
    send: async (body, plan) =>
      (await client.PUT('/make-room', { params: { query: { plan } }, body })).data,
    done: async (answer) => {
      offerUndo('The settings for the disks were saved.', answer)
      await queries.invalidateQueries()
    },
  })
}

function Versions({ rules }: { rules: Rules }) {
  const mayEdit = useCan()('settings.update')
  const [kept, setKept] = useState(String(rules.kept))
  const { ask, pending, error, question } = useSave()
  const wanted = numberIn(kept, 1, 50)
  return (
    <Section
      title="Earlier versions"
      about="The versions of each app that stay on its server, so that you can go back at once. The one before the live version always stays."
    >
      <form
        className="flex max-w-80 flex-col items-start gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          if (wanted) ask({ ...rules, kept: wanted })
        }}
      >
        <Field
          label="Versions to keep"
          name="kept"
          inputMode="numeric"
          autoComplete="off"
          hint="From 1 to 50. An app can have a number of its own, on its page Usage."
          disabled={!mayEdit}
          value={kept}
          onChange={(event) => setKept(event.target.value)}
        />
        <Problem error={error} />
        {kept !== String(rules.kept) && (
          <Button type="submit" look="plain" disabled={pending || !wanted}>
            Save the number
          </Button>
        )}
      </form>
      {question}
    </Section>
  )
}

function FullDisk({ rules }: { rules: Rules }) {
  const mayEdit = useCan()('settings.update')
  const [percent, setPercent] = useState(String(rules.percent))
  const { ask, pending, error, question } = useSave()
  const wanted = numberIn(percent, 50, 95)
  return (
    <>
      <Section title="When a disk fills up">
        <List label="When a disk fills up">
          <Row
            title={
              <span className="flex flex-wrap items-center gap-2">
                Make room by itself
                <Status look={rules.automatic ? 'live' : 'asleep'}>
                  {rules.automatic ? 'On' : 'Off'}
                </Status>
              </span>
            }
            about="Podnest first deletes the build cache and what failed deploys left behind. If that is not enough, the oldest versions of the apps go. By itself it only deletes versions that can be built again from a commit, and never your data."
          >
            {mayEdit && (
              <Button
                look={rules.automatic ? 'warn-soft' : 'go-soft'}
                aria-label={`Switch making room by itself ${rules.automatic ? 'off' : 'on'}`}
                disabled={pending}
                onClick={() => ask({ ...rules, automatic: !rules.automatic })}
              >
                {rules.automatic ? 'Switch off' : 'Switch on'}
              </Button>
            )}
          </Row>
        </List>
        <form
          className="flex max-w-80 flex-col items-start gap-4"
          onSubmit={(event) => {
            event.preventDefault()
            if (wanted) ask({ ...rules, percent: wanted })
          }}
        >
          <Field
            label="Start when a disk is this full, in %"
            name="percent"
            inputMode="numeric"
            autoComplete="off"
            hint="From 50 to 95. It also starts when less than 2 GB are free."
            disabled={!mayEdit}
            value={percent}
            onChange={(event) => setPercent(event.target.value)}
          />
          {percent !== String(rules.percent) && (
            <Button type="submit" look="plain" disabled={pending || !wanted}>
              Save the limit
            </Button>
          )}
        </form>
        <Problem error={error} />
      </Section>
      {question}
    </>
  )
}

const Servers = ({ servers }: { servers: ServerRoom[] }) => (
  <Section title="Servers" about="What went last time. The activity list names each version.">
    <List label="Servers">
      {servers.map((server) => (
        <Server key={server.id} server={server} />
      ))}
    </List>
  </Section>
)

function Server({ server }: { server: ServerRoom }) {
  const { id, name, working, last } = server
  const can = useCan()
  const queries = useQueryClient()
  const { ask, pending, error, question } = useAskFirst<null>({
    title: `Make room on ${name} now?`,
    action: 'Make room',
    send: async (_, plan) =>
      (await client.POST('/servers/{id}/make-room', { params: { path: { id }, query: { plan } } }))
        .data,
    done: () => queries.invalidateQueries(),
  })
  return (
    <Row
      title={name}
      about={
        <>
          {last ? (
            <>
              <Time at={last.at} />: {lastDid(last)}
            </>
          ) : (
            'Podnest did not have to make room yet.'
          )}
          {last?.problem && <span className="block text-failed">{last.problem}</span>}
          <Problem error={error} />
        </>
      }
    >
      {working ? (
        <Status look="building">Making room</Status>
      ) : (
        can('system.update') && (
          <Button
            look="quiet"
            aria-label={`Make room on ${name} now`}
            disabled={pending}
            onClick={() => ask(null)}
          >
            Make room now
          </Button>
        )
      )}
      {question}
    </Row>
  )
}
