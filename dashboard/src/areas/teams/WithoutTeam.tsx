import { useMutation, useQuery } from '@tanstack/react-query'
import { Trash2 } from 'lucide-react'
import { useState } from 'react'
import { useCan } from '../../api/access'
import { api, client } from '../../api/client'
import { Confirm } from '../../ui/changes'
import { Table } from '../../ui/Table'
import { closeUndo } from '../../ui/undo'
import { AskAgain, useAgain } from '../account/again'
import { readAll, useRefresh } from '../projects/data'
import { Face, IconButton, Named, Section } from './parts'

/** For the Owner of the install: accounts that are left over after their last team. */
export function WithoutTeam() {
  const me = api.useQuery('get', '/me')
  const can = useCan()
  const people = useQuery({
    queryKey: ['get', '/people/without-team', 'all'],
    enabled: can('*'),
    // An Owner of only another team may not see it, and asking again does not help.
    retry: false,
    queryFn: () =>
      readAll(async (after) => {
        const query = { limit: 100, after }
        const { data } = await client.GET('/people/without-team', { params: { query } })
        return data!
      }),
  })
  if (!me.data || !people.data?.length) return null
  return (
    <AskAgain me={me.data} why="this deletes an account">
      <Section title="People without a team">
        <Table
          label="People without a team"
          rows={people.data}
          id={(person) => person.id}
          empty=""
          columns={[
            {
              title: 'Person',
              cell: ({ name, email }) => (
                <Named icon={<Face name={name} />} about={email}>
                  {name}
                </Named>
              ),
            },
          ]}
          actions={(person) => <Delete {...person} />}
        />
      </Section>
    </AskAgain>
  )
}

function Delete({ id, name, email }: { id: string; name: string; email: string }) {
  const [asking, setAsking] = useState(false)
  const again = useAgain()
  const refresh = useRefresh()
  const remove = useMutation({
    mutationFn: () =>
      again(() => client.DELETE('/people/{user_id}', { params: { path: { user_id: id } } })),
    onSuccess: async () => {
      closeUndo()
      await refresh()
    },
  })
  return (
    <>
      <IconButton
        look="danger-soft"
        icon={Trash2}
        label={`Delete the account of ${name}`}
        onClick={() => setAsking(true)}
      />
      {asking && (
        <Confirm
          look="danger"
          title={`Delete the account of ${name}?`}
          action="Delete account"
          pending={remove.isPending}
          error={remove.error}
          onConfirm={() => remove.mutate()}
          close={() => {
            remove.reset()
            setAsking(false)
          }}
        >
          <p className="wrap-anywhere">
            {email} cannot sign in any more. You can invite them again. If a company login lets new
            people join, they can also come back with that. This cannot be undone.
          </p>
        </Confirm>
      )}
    </>
  )
}
