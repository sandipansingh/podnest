import { useState } from 'react'
import { useCan } from '../../api/access'
import { api } from '../../api/client'
import type { DeployHook, Project, Service } from '../../api/schema'
import { Button, Empty, Field, Load, Problem } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { Check } from '../../ui/fields'
import { useRefresh } from '../projects/data'
import { List, OnlyOnce, Section, time } from '../teams/parts'
import { nounOf } from '../projects/noun'

/** Secret addresses that start a deploy of one app, such as for a CMS or a script. */
export function DeployHooks({ app, project }: { app: Service; project: Project }) {
  const params = { path: { id: app.id } }
  const hooks = api.useQuery('get', '/services/{id}/deploy-hooks', { params })
  const refresh = useRefresh()
  const can = useCan()
  const place = {
    team_id: project.team_id,
    project_id: project.id,
    environment_id: app.environment_id,
  }
  const mayDelete = can('services.update', place)
  const [secret, setSecret] = useState<string>()
  const [made, setMade] = useState(0)
  // `gcTime` forgets the address when this page is closed.
  const create = api.useMutation('post', '/services/{id}/deploy-hooks', {
    gcTime: 0,
    onSuccess: async (answer) => {
      // Without a domain for Podnest, the server sends only the path.
      if ('url' in answer) setSecret(new URL(answer.url, window.location.origin).href)
      setMade((before) => before + 1)
      create.reset()
      await refresh()
    },
  })
  return (
    <Section title="Deploy hooks">
      <p className="text-muted">
        A secret address that deploys the newest version when another program calls it, for example
        after somebody changed a text in your CMS. It works until it is deleted, also if the person
        who made it leaves the team. It can send a message, which the list of deploys shows.
      </p>
      {secret && (
        <OnlyOnce
          title="The new address"
          label="Address"
          secret={secret}
          close={() => setSecret(undefined)}
        >
          <p>
            Copy it now, because it is not shown again. The other program has to call it with POST.
            Everyone who knows it can start a deploy.
          </p>
        </OnlyOnce>
      )}
      <Load query={hooks}>
        {({ items }) =>
          items.length === 0 ? (
            <Empty>This {nounOf(app)} has no deploy hooks yet.</Empty>
          ) : (
            <List>
              {items.map((hook) => (
                <Row
                  key={hook.id}
                  app={app}
                  hook={hook}
                  mayDelete={mayDelete}
                  mayLet={mayDelete && can('deploys.create', place)}
                />
              ))}
            </List>
          )
        }
      </Load>
      {mayDelete && can('deploys.create', place) && (
        <form
          // An empty form for the next one.
          key={made}
          className="flex max-w-lg flex-col items-start gap-3"
          onSubmit={(event) => {
            event.preventDefault()
            const name = String(new FormData(event.currentTarget).get('name'))
            create.mutate({ params, body: { name } })
          }}
        >
          <Field
            label="Name of the new deploy hook"
            name="name"
            required
            hint="Such as the program that calls it."
            error={create.error}
          />
          <Problem error={create.error} fields={['name']} />
          <Button look="plain" type="submit" disabled={create.isPending}>
            Create deploy hook
          </Button>
        </form>
      )}
    </Section>
  )
}

function Row(props: { app: Service; hook: DeployHook; mayDelete: boolean; mayLet: boolean }) {
  const { app, hook, mayDelete, mayLet } = props
  const path = { id: app.id, item: hook.id }
  const [asking, setAsking] = useState(false)
  const refresh = useRefresh()
  const remove = api.useMutation('delete', '/services/{id}/deploy-hooks/{item}', {
    onSuccess: async (answer) => {
      offerUndo(`The deploy hook ${hook.name} was deleted.`, answer)
      await refresh()
    },
  })
  const edit = api.useMutation('put', '/services/{id}/deploy-hooks/{item}', {
    onSuccess: async (answer, { body }) => {
      offerUndo(
        body.may_choose
          ? `${hook.name} may choose the version now.`
          : `${hook.name} may not choose the version any more.`,
        answer,
      )
      await refresh()
    },
  })
  const kind = app.source?.kind
  // Uploaded files and pasted ones have no versions to choose from.
  const what =
    kind === 'image'
      ? 'the tag of the image'
      : kind === 'git' || kind === 'github'
        ? 'the commit'
        : undefined
  return (
    <li className="flex flex-wrap items-center gap-2 px-4 py-3">
      <div className="min-w-0 flex-1 basis-48">
        <p className="break-words">{hook.name}</p>
        <p className="text-muted">
          {hook.last_used_at ? `Last used ${time(hook.last_used_at)}` : 'Never used'}
        </p>
        {(what || hook.may_choose) && (
          <div className="mt-2">
            <Check
              label={`May choose ${what ?? 'the version'}`}
              hint="Then everyone who knows the address decides which version runs here. It can never be another image or another branch."
              checked={hook.may_choose}
              disabled={edit.isPending || !(hook.may_choose ? mayDelete : mayLet)}
              onChange={({ target }) =>
                edit.mutate({ params: { path }, body: { may_choose: target.checked } })
              }
            />
            <Problem error={edit.error} />
          </div>
        )}
      </div>
      {mayDelete && (
        <Button
          look="danger-soft"
          aria-label={`Delete the deploy hook ${hook.name}`}
          onClick={() => setAsking(true)}
        >
          Delete
        </Button>
      )}
      {asking && (
        <Confirm
          look="danger"
          title={`Delete the deploy hook ${hook.name}?`}
          action="Delete deploy hook"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params: { path } })}
          close={() => {
            remove.reset()
            setAsking(false)
          }}
        >
          <p>Its address stops working at once.</p>
        </Confirm>
      )}
    </li>
  )
}
