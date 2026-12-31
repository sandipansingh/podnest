import { Link, useNavigate } from '@tanstack/react-router'
import { Plus } from 'lucide-react'
import { useState } from 'react'
import { allows } from '../../api/access'
import { api } from '../../api/client'
import type { StatusPage } from '../../api/schema'
import { Button, Field, Load, Screen } from '../../ui'
import { focus, Select } from '../../ui/fields'
import { Table } from '../../ui/Table'
import { useRefresh } from '../projects/data'
import { FormWindow } from '../teams/parts'
import { EDIT, OnOff } from './parts'

type Team = { id: string; name: string }

export default function StatusPages() {
  const roles = api.useQuery('get', '/me').data?.teams ?? []
  const pages = api.useQuery('get', '/status-pages')
  const [adding, setAdding] = useState(false)
  // Somebody can have several roles in one team.
  const names = new Map(roles.map(({ id, name }) => [id, name]))
  const teams = [...names]
    .map(([id, name]) => ({ id, name }))
    .filter(({ id }) => allows(roles, EDIT, { team_id: id }))
  const team = {
    title: 'Team',
    cell: (page: StatusPage) => <span className="text-muted">{names.get(page.team_id)}</span>,
    wideOnly: true,
  }
  return (
    <Screen
      title="Status pages"
      about="A public page that tells your visitors which apps work. It is off until you switch it on."
      actions={
        teams.length > 0 && (
          <Button onClick={() => setAdding(true)}>
            <Plus size={16} />
            New status page
          </Button>
        )
      }
    >
      {adding && <NewPage teams={teams} close={() => setAdding(false)} />}
      <Load query={pages}>
        {({ items }) => (
          <Table
            label="Status pages"
            rows={items}
            id={(page) => page.id}
            empty="There is no status page yet. Make one, choose its apps, and switch it on."
            columns={[
              {
                title: 'Name',
                cell: (page) => (
                  <Link
                    to="/status-pages/$pageId"
                    params={{ pageId: page.id }}
                    className="underline-offset-4 hover:underline"
                  >
                    {page.name}
                  </Link>
                ),
              },
              { title: 'Apps', cell: (page) => page.apps.length, right: true, wideOnly: true },
              ...(names.size > 1 ? [team] : []),
              { title: 'Status', cell: (page) => <OnOff page={page} /> },
            ]}
          />
        )}
      </Load>
    </Screen>
  )
}

function NewPage({ teams, close }: { teams: Team[]; close: () => void }) {
  const navigate = useNavigate()
  const refresh = useRefresh()
  const create = api.useMutation('post', '/status-pages', {
    onSuccess: async (answer) => {
      if (!('id' in answer)) return
      await refresh()
      await navigate({ to: '/status-pages/$pageId', params: { pageId: answer.id } })
    },
  })
  return (
    <FormWindow
      title="New status page"
      action="Create status page"
      pending={create.isPending}
      error={create.error}
      fields={['name']}
      close={close}
      send={(form) =>
        create.mutate({
          body: {
            name: String(form.get('name')),
            team_id: String(form.get('team_id') ?? teams[0]!.id),
          },
        })
      }
    >
      <Field
        ref={focus}
        label="Name"
        name="name"
        required
        maxLength={200}
        placeholder="My Shop"
        hint="Your visitors read it. The address is made from it and does not change later."
        error={create.error}
      />
      {teams.length > 1 && (
        <Select label="Team" name="team_id" error={create.error}>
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
