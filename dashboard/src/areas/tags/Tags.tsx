import { useState } from 'react'
import { allows } from '../../api/access'
import { api } from '../../api/client'
import type { MyTeam, Tag } from '../../api/schema'
import { Button, Empty, Field, Load, Problem, Screen } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { focus } from '../../ui/fields'
import { useRefresh } from '../projects/data'
import { List, Section } from '../teams/parts'
import { Name, useTags } from './data'

export default function Tags() {
  const me = api.useQuery('get', '/me')
  return (
    <Screen title="Tags">
      <p className="text-muted">Words to sort your apps by. Give them to an app on its settings.</p>
      <Load query={me}>
        {({ teams }) => {
          const names = [...new Map(teams.map(({ id, name }) => [id, name]))]
          return names.map(([id, name]) => (
            <Team key={id} id={id} title={names.length > 1 ? name : 'Your tags'} roles={teams} />
          ))
        }}
      </Load>
    </Screen>
  )
}

function Team({ id, title, roles }: { id: string; title: string; roles: MyTeam[] }) {
  const tags = useTags()
  const refresh = useRefresh()
  const [adding, setAdding] = useState(false)
  const mayEdit = allows(roles, 'services.update', { team_id: id })
  const create = api.useMutation('post', '/tags', {
    onSuccess: async (answer, { body }) => {
      offerUndo(`The tag ${body.name} was created.`, answer)
      await refresh()
      setAdding(false)
    },
  })
  return (
    <Section
      title={title}
      actions={
        mayEdit &&
        !adding && (
          <Button look="plain" onClick={() => setAdding(true)}>
            New tag
          </Button>
        )
      }
    >
      {adding && (
        <TagForm
          action="Create tag"
          pending={create.isPending}
          error={create.error}
          send={(tag) => create.mutate({ body: { team_id: id, ...tag } })}
          close={() => {
            create.reset()
            setAdding(false)
          }}
        />
      )}
      <Load query={tags}>
        {(all) => {
          const items = all.filter((tag) => tag.team_id === id)
          if (items.length === 0) return <Empty>There are no tags yet.</Empty>
          return (
            <List>
              {items.map((tag) => (
                <li key={tag.id} className="px-4 py-3">
                  <Row tag={tag} mayEdit={mayEdit} />
                </li>
              ))}
            </List>
          )
        }}
      </Load>
    </Section>
  )
}

type TagFormProps = {
  tag?: Tag
  action: string
  pending: boolean
  error: unknown
  send: (tag: { name: string; color: string }) => void
  close: () => void
}

function TagForm({ tag, action, pending, error, send, close }: TagFormProps) {
  return (
    <form
      className="flex max-w-sm flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        const form = new FormData(event.currentTarget)
        send({ name: String(form.get('name')), color: String(form.get('color')) })
      }}
    >
      <Field ref={focus} label="Name" name="name" required defaultValue={tag?.name} error={error} />
      <Field
        label="Color"
        name="color"
        type="color"
        defaultValue={tag?.color ?? '#808080'}
        error={error}
      />
      <Problem error={error} fields={['name', 'color']} />
      <div className="flex gap-2">
        <Button type="submit" disabled={pending}>
          {action}
        </Button>
        <Button look="plain" onClick={close}>
          Cancel
        </Button>
      </div>
    </form>
  )
}

function Row({ tag, mayEdit }: { tag: Tag; mayEdit: boolean }) {
  const [open, setOpen] = useState<'edit' | 'delete'>()
  const refresh = useRefresh()
  const params = { path: { id: tag.id } }
  const done = (text: string) => async (answer: unknown) => {
    offerUndo(text, answer)
    await refresh()
    setOpen(undefined)
  }
  const change = api.useMutation('patch', '/tags/{id}', { onSuccess: done('The tag was changed.') })
  const remove = api.useMutation('delete', '/tags/{id}', {
    onSuccess: done(`The tag ${tag.name} was deleted.`),
  })
  const close = () => {
    change.reset()
    remove.reset()
    setOpen(undefined)
  }
  if (open === 'edit') {
    return (
      <TagForm
        tag={tag}
        action="Save"
        pending={change.isPending}
        error={change.error}
        send={(body) => change.mutate({ params, body })}
        close={close}
      />
    )
  }
  return (
    <div className="flex flex-wrap items-center justify-between gap-2">
      <Name tag={tag} />
      {mayEdit && (
        <div className="flex gap-2">
          <Button look="plain" aria-label={`Change ${tag.name}`} onClick={() => setOpen('edit')}>
            Change
          </Button>
          <Button look="plain" aria-label={`Delete ${tag.name}`} onClick={() => setOpen('delete')}>
            Delete
          </Button>
        </div>
      )}
      {open === 'delete' && (
        <Confirm
          title={`Delete the tag ${tag.name}?`}
          action="Delete tag"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate({ params })}
          close={close}
        >
          <p>It is taken off all apps. The apps stay.</p>
        </Confirm>
      )}
    </div>
  )
}
