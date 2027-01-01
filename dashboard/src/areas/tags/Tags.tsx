import { Pencil, Plus, Trash2 } from 'lucide-react'
import { useState } from 'react'
import { allows } from '../../api/access'
import { api } from '../../api/client'
import type { MyTeam, Tag } from '../../api/schema'
import { Button, Field, Load, Screen } from '../../ui'
import { Confirm, offerUndo } from '../../ui/changes'
import { focus, Select } from '../../ui/fields'
import { Table, Tools } from '../../ui/Table'
import { useRefresh } from '../projects/data'
import { FormWindow, IconButton } from '../teams/parts'
import { Name, useTags } from './data'

const EDIT = 'services.update'

type Team = { id: string; name: string }

export default function Tags() {
  const roles = api.useQuery('get', '/me').data?.teams ?? []
  const tags = useTags()
  const [adding, setAdding] = useState(false)
  const [text, find] = useState('')
  // Somebody can have several roles in one team.
  const names = new Map(roles.map(({ id, name }) => [id, name]))
  const teams = [...names]
    .map(([id, name]) => ({ id, name }))
    .filter(({ id }) => allows(roles, EDIT, { team_id: id }))
  const matches = (tag: Tag) => tag.name.toLowerCase().includes(text.trim().toLowerCase())
  return (
    <Screen
      title="Tags"
      about="Words to sort your apps by. Give them to an app on its settings."
      actions={
        teams.length > 0 && (
          <Button onClick={() => setAdding(true)}>
            <Plus size={16} />
            New tag
          </Button>
        )
      }
    >
      {adding && <NewTag teams={teams} close={() => setAdding(false)} />}
      <Load query={tags}>
        {(all) => (
          <>
            {all.length > 1 && <Tools label="Find a tag" text={text} find={find} />}
            <Table
              label="Tags"
              rows={all.filter(matches).toSorted((a, b) => a.name.localeCompare(b.name))}
              id={(tag) => tag.id}
              empty={text ? 'No tag has this name.' : 'There are no tags yet.'}
              columns={[
                { title: 'Tag', cell: (tag) => <Name tag={tag} /> },
                ...(names.size > 1
                  ? [
                      {
                        title: 'Team',
                        cell: (tag: Tag) => (
                          <span className="text-muted wrap-anywhere">{names.get(tag.team_id)}</span>
                        ),
                      },
                    ]
                  : []),
              ]}
              actions={(tag) => <Actions tag={tag} roles={roles} />}
            />
          </>
        )}
      </Load>
    </Screen>
  )
}

function NewTag({ teams, close }: { teams: Team[]; close: () => void }) {
  const refresh = useRefresh()
  const create = api.useMutation('post', '/tags', {
    onSuccess: async (answer, { body }) => {
      offerUndo(`The tag ${body.name} was created.`, answer)
      await refresh()
      close()
    },
  })
  return (
    <TagWindow
      title="New tag"
      action="Create tag"
      teams={teams}
      pending={create.isPending}
      error={create.error}
      send={(tag, team_id) => create.mutate({ body: { team_id: team_id ?? teams[0]!.id, ...tag } })}
      close={close}
    />
  )
}

type TagWindowProps = {
  title: string
  action: string
  tag?: Tag
  /** Where a new one can go. */
  teams?: Team[]
  pending: boolean
  error: unknown
  send: (tag: { name: string; color: string }, team_id?: string) => void
  close: () => void
}

function TagWindow({ tag, teams = [], send, ...props }: TagWindowProps) {
  const { error } = props
  return (
    <FormWindow
      {...props}
      fields={['name', 'color', ...(teams.length > 1 ? ['team_id'] : [])]}
      send={(form) =>
        send(
          { name: String(form.get('name')), color: String(form.get('color')) },
          form.has('team_id') ? String(form.get('team_id')) : undefined,
        )
      }
    >
      <Field ref={focus} label="Name" name="name" required defaultValue={tag?.name} error={error} />
      <Field
        label="Color"
        name="color"
        type="color"
        defaultValue={tag?.color ?? '#808080'}
        error={error}
      />
      {teams.length > 1 && (
        <Select label="Team" name="team_id" error={error}>
          {teams.map(({ id, name }) => (
            <option key={id} value={id}>
              {name}
            </option>
          ))}
        </Select>
      )}
    </FormWindow>
  )
}

function Actions({ tag, roles }: { tag: Tag; roles: MyTeam[] }) {
  const [open, setOpen] = useState<'change' | 'delete'>()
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
  if (!allows(roles, EDIT, { team_id: tag.team_id })) return null
  return (
    <>
      <IconButton icon={Pencil} label={`Change ${tag.name}`} onClick={() => setOpen('change')} />
      <IconButton
        look="danger-soft"
        icon={Trash2}
        label={`Delete ${tag.name}`}
        onClick={() => setOpen('delete')}
      />
      {open === 'change' && (
        <TagWindow
          title={`Change the tag ${tag.name}`}
          action="Save tag"
          tag={tag}
          pending={change.isPending}
          error={change.error}
          send={(body) => change.mutate({ params, body })}
          close={close}
        />
      )}
      {open === 'delete' && (
        <Confirm
          look="danger"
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
    </>
  )
}
